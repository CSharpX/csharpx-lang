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
    // Divide the output into disjoint strips. Use at most two WIDTH-sized
    // vectors, regardless of the number of physical rows or columns.
    pub(super) fn column_vector(&self, out: &mut String) -> Result<()> {
        writeln!(
            out,
            r#"
__global__ __vector__ void gpu_{}(__gm__ float* v0, __gm__ float* v1, int32_t v2, int32_t v3) {{
    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, {});
    auto x = tmp.Get<float>();
    auto total = x[{WIDTH}];
    AscendC::GlobalTensor<float> input, output;
    input.SetGlobalBuffer(v0, v2*v3);
    output.SetGlobalBuffer(v1, v2);
    const int blocks = int(AscendC::GetBlockNum());
    const int rounded = ((v2-1)/blocks/8+1)*8;
    const int strip = rounded > {WIDTH} ? {WIDTH} : rounded;
    for (int64_t col=int64_t(AscendC::GetBlockIdx())*strip; col<v2; col+=int64_t(blocks)*strip) {{
        const int valid = v2-col < strip ? int(v2-col) : strip;
        const AscendC::DataCopyExtParams bytes{{1, uint32_t(valid)*4u, 0, 0, 0}};
        AscendC::Duplicate(total, 0.0f, valid);
        {SYNC}
        for (int64_t row=0; row<v3; ++row) {{
            AscendC::DataCopyPad(x, input[row*v2+col], bytes, AscendC::DataCopyPadExtParams<float>{{false,0,0,0.0f}});
            {SYNC}
            AscendC::Add(total, total, x, valid);
            {SYNC}
        }}"#,
            self.name, self.scratch_bytes
        )?;
        if self.operation == Kind::ColumnMean {
            writeln!(
                out,
                "        AscendC::Muls(total, total, 1.0f / float(v3), valid);\n        {SYNC}"
            )?;
        }
        writeln!(
            out,
            "        AscendC::DataCopyPad(output[col], total, bytes);\n        {SYNC}\n    }}\n}}"
        )?;
        Ok(())
    }

    pub(super) fn vector(&self, out: &mut String) -> Result<()> {
        let labels = self.operation == Kind::CrossEntropy;
        let extra = if labels { ", __gm__ int32_t* v4" } else { "" };
        writeln!(
            out,
            "\n__global__ __vector__ void gpu_{}(__gm__ float* v0, __gm__ float* v1, int32_t v2, int32_t v3{extra}) {{",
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
            if self.operation.full_output() {
                "v2 * v3"
            } else {
                "v2"
            }
        )?;
        if labels {
            writeln!(
                out,
                "    AscendC::GlobalTensor<int32_t> targets;\n    targets.SetGlobalBuffer(v4, v2);\n    auto target = tmp.Get<int32_t>()[{}];",
                WIDTH * 4
            )?;
        }
        out.push_str("    for (int64_t row = AscendC::GetBlockIdx(); row < v2; row += AscendC::GetBlockNum()) {\n        const int64_t base = row * v3;\n");
        if labels {
            writeln!(
                out,
                r#"        const AscendC::DataCopyExtParams one{{1, 4, 0, 0, 0}};
        AscendC::DataCopyPad(target, targets[row], one, AscendC::DataCopyPadExtParams<int32_t>{{false,0,0,0}});
        {SYNC}
        const int label = target.GetValue(0);
        float picked = 0.0f;
        {SYNC}"#
            )?;
        }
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
        if labels {
            writeln!(
                out,
                "            if (label >= pos && label < pos + valid) picked = x.GetValue(int(label - pos));\n            {SYNC}"
            )?;
        }
        if self.normalize() {
            // Maintain a shared scale across chunks. A higher maximum only
            // rescales the accumulated prefix, never the stored input.
            vector_op(out, "ReduceMax<float>(result, x, scratch, valid, false)")?;
            writeln!(
                out,
                "            float hi = result.GetValue(0);\n            {SYNC}"
            )?;
            if self.operation == Kind::LogSumExp {
                out.push_str("            if (hi > 3.402823466e38f) hi = 3.402823466e38f;\n");
            }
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
        if self.operation == Kind::SafeSoftmax {
            // The online maximum starts at -FLT_MAX, so exp(-inf)
            // contributes exactly zero even for fully masked prefixes.
            out.push_str("        if (sum == 0.0f) sum = 1.0f;\n");
        }
        if self.normalize() && !matches!(self.operation, Kind::Softmax | Kind::SafeSoftmax) {
            writeln!(
                out,
                "        result.SetValue(0, sum);\n        {SYNC}\n        AscendC::Ln(scratch, result, 1);\n        {SYNC}\n        const float logSum = scratch.GetValue(0);\n        {SYNC}"
            )?;
        }
        if self.operation.full_output() {
            chunk(out)?;
            // A single tile retains shifted and exps across the sum.
            writeln!(out, "            if (v3 > {WIDTH}) {{")?;
            load(out)?;
            vector_op(out, "Adds(shifted, x, -peak, valid)")?;
            if matches!(self.operation, Kind::Softmax | Kind::SafeSoftmax) {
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
            let value = match self.operation {
                Kind::Mean => "sum / float(v3)",
                Kind::CrossEntropy => "label >= 0 && label < v3 ? (peak - picked) + logSum : 0.0f",
                Kind::LogSumExp => "peak + logSum",
                _ => "sum",
            };
            writeln!(out, "        result.SetValue(0, {value});\n        {SYNC}")?;
            out.push_str("        const AscendC::DataCopyExtParams scalar{1, 4, 0, 0, 0};\n        AscendC::DataCopyPad(output[row], result, scalar);\n");
            writeln!(out, "        {SYNC}")?;
        }
        out.push_str("    }\n}\n");
        Ok(())
    }
}
