//! A2/A3 streaming AIV lowering. Each AIV completes entire rows. In
//! particular, multi-tile softmax uses a *row* maximum and denominator.
use super::{Kind, RowPlan, WIDTH};
use anyhow::Result;
use std::fmt::Write;

const SYNC: &str = "AscendC::PipeBarrier<PIPE_ALL>();";

fn chunk(out: &mut String) -> Result<()> {
    writeln!(
        out,
        "        for (int64_t pos = 0; pos < v3; pos += {WIDTH}) {{"
    )?;
    writeln!(
        out,
        "            const int valid = v3 - pos < {WIDTH} ? int(v3 - pos) : {WIDTH};"
    )?;
    out.push_str(
        "            const AscendC::DataCopyExtParams bytes{1, uint32_t(valid)*4u, 0, 0, 0};\n",
    );
    Ok(())
}

fn load(out: &mut String) -> Result<()> {
    vector_op(
        out,
        "DataCopyPad(x, input[base+pos], bytes, AscendC::DataCopyPadExtParams<float>{false, 0, 0, 0.0f})",
    )
}

fn vector_op(out: &mut String, op: &str) -> Result<()> {
    writeln!(out, "            AscendC::{op};\n            {SYNC}")?;
    Ok(())
}

impl RowPlan {
    pub(super) fn vector(&self, out: &mut String) -> Result<()> {
        writeln!(
            out,
            "\n__global__ __vector__ void gpu_{}(__gm__ float* v0, __gm__ float* v1, int32_t v2, int32_t v3) {{",
            self.name
        )?;
        out.push_str(
            "    AscendC::TPipe pipe;\n    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;\n",
        );
        writeln!(out, "    pipe.InitBuffer(tmp, {});", self.scratch_bytes)?;
        out.push_str("    auto x = tmp.Get<float>();\n");
        if self.operation != Kind::Prod {
            writeln!(out, "    auto scratch = x[{WIDTH}];")?;
        }
        writeln!(out, "    auto result = x[{}];", self.scratch_bytes / 4 - 8)?;
        if self.normalize() {
            writeln!(
                out,
                "    auto shifted = x[{}];\n    auto exps = x[{}];",
                WIDTH * 2,
                WIDTH * 3
            )?;
        }
        out.push_str("    AscendC::GlobalTensor<float> input, output;\n    input.SetGlobalBuffer(v0, v2 * v3);\n");
        writeln!(
            out,
            "    output.SetGlobalBuffer(v1, {});",
            if self.normalize() { "v2 * v3" } else { "v2" }
        )?;
        out.push_str("    for (int64_t row = AscendC::GetBlockIdx(); row < v2; row += AscendC::GetBlockNum()) {\n        const int64_t base = row * v3;\n");
        if self.normalize() {
            out.push_str("        float peak = -3.402823466e38f;\n");
        }
        out.push_str(if self.operation == Kind::Prod {
            "        float sum = 1.0f;\n"
        } else {
            "        float sum = 0.0f;\n"
        });
        chunk(out)?;
        load(out)?;
        if self.normalize() {
            // Maintain a shared scale across chunks. A higher maximum only
            // rescales the accumulated prefix, never the stored input.
            vector_op(out, "ReduceMax<float>(result, x, scratch, valid, false)")?;
            writeln!(
                out,
                "            const float hi = result.GetValue(0);\n            {SYNC}"
            )?;
            out.push_str("            if (hi > peak) {\n                if (pos != 0) {\n");
            writeln!(
                out,
                "                    result.SetValue(0, peak - hi);\n                    {SYNC}\n                    AscendC::Exp(scratch, result, 1);\n                    {SYNC}\n                    sum *= scratch.GetValue(0);\n                    {SYNC}"
            )?;
            out.push_str("                }\n                peak = hi;\n            }\n");
            vector_op(out, "Adds(shifted, x, -peak, valid)")?;
            vector_op(out, "Exp(exps, shifted, valid)")?;
            vector_op(out, "ReduceSum<float>(result, exps, scratch, valid)")?;
        } else if self.operation == Kind::Prod {
            // Each upper half starts on a 32-byte boundary. The destination
            // exactly aliases src0, and never touches the upper half. No tail
            // padding participates in the product.
            writeln!(
                out,
                r#"            for (int step = {}; step >= 8; step >>= 1) {{
                if (valid > step) {{
                    const int active = valid - step < step ? valid - step : step;
                    AscendC::Mul(x, x, x[step], active);
                    {SYNC}
                }}
            }}
            for (int j = 0; j < 8 && j < valid; ++j) sum *= x.GetValue(j);
            {SYNC}
        }}"#,
                WIDTH / 2
            )?;
        } else {
            if self.operation == Kind::SumSquares {
                vector_op(out, "Mul(x, x, x, valid)")?;
            }
            vector_op(out, "ReduceSum<float>(result, x, scratch, valid)")?;
        }
        if self.operation != Kind::Prod {
            writeln!(
                out,
                "            sum += result.GetValue(0);\n            {SYNC}\n        }}"
            )?;
        }
        if self.normalize() {
            if self.operation == Kind::LogSoftmax {
                writeln!(
                    out,
                    "        result.SetValue(0, sum);\n        {SYNC}\n        AscendC::Ln(scratch, result, 1);\n        {SYNC}\n        const float logSum = scratch.GetValue(0);\n        {SYNC}"
                )?;
            }
            chunk(out)?;
            // A single tile retains shifted and exps across the sum.
            writeln!(out, "            if (v3 > {WIDTH}) {{")?;
            load(out)?;
            vector_op(out, "Adds(shifted, x, -peak, valid)")?;
            if self.operation == Kind::Softmax {
                vector_op(out, "Exp(exps, shifted, valid)")?;
            }
            out.push_str("            }\n");
            if self.operation == Kind::LogSoftmax {
                vector_op(out, "Adds(x, shifted, -logSum, valid)")?;
            } else {
                vector_op(out, "Muls(x, exps, 1.0f / sum, valid)")?;
            }
            vector_op(out, "DataCopyPad(output[base+pos], x, bytes)")?;
            out.push_str("        }\n");
        } else {
            let value = if self.operation == Kind::Mean {
                "sum / float(v3)"
            } else {
                "sum"
            };
            writeln!(out, "        result.SetValue(0, {value});\n        {SYNC}")?;
            out.push_str("        const AscendC::DataCopyExtParams scalar{1, 4, 0, 0, 0};\n        AscendC::DataCopyPad(output[row], result, scalar);\n");
            writeln!(out, "        {SYNC}")?;
        }
        out.push_str("    }\n}\n");
        Ok(())
    }
}
