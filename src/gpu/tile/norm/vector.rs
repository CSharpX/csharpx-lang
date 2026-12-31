//! A2/A3 AIV. Four disjoint, reusable 8 KiB tensors and one 32 B result.
//! All chunks of a row contribute to the same scalar statistics.
use super::{NormPlan, Result, WIDTH, Write};

const SYNC: &str = "AscendC::PipeBarrier<PIPE_ALL>();";

fn op(out: &mut String, call: &str) -> Result<()> {
    writeln!(out, "            AscendC::{call};\n            {SYNC}")?;
    Ok(())
}

fn load(out: &mut String, dst: &str, src: &str) -> Result<()> {
    op(
        out,
        &format!(
            "DataCopyPad({dst}, {src}, bytes, AscendC::DataCopyPadExtParams<float>{{false, 0, 0, 0.0f}})"
        ),
    )
}

fn chunk(out: &mut String) -> Result<()> {
    writeln!(
        out,
        r#"        for (int64_t pos = 0; pos < width; pos += {WIDTH}) {{
            const int valid = width - pos < {WIDTH} ? int(width - pos) : {WIDTH};
            const AscendC::DataCopyExtParams bytes{{1, uint32_t(valid) * 4u, 0, 0, 0}};"#
    )?;
    Ok(())
}

fn accumulate(out: &mut String, src: &str, dst: &str) -> Result<()> {
    op(
        out,
        &format!("ReduceSum<float>(result, {src}, work, valid)"),
    )?;
    writeln!(
        out,
        "            {dst} += result.GetValue(0);\n            {SYNC}\n        }}"
    )?;
    Ok(())
}

impl NormPlan {
    pub(super) fn vector(&self, out: &mut String) -> Result<()> {
        let params = self.parameters("__gm__ ");
        writeln!(
            out,
            r#"
__global__ __vector__ void gpu_{}({params}) {{
    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, {});
    auto data = tmp.Get<float>();
    auto aux = data[{WIDTH}];
    auto work = data[{}];
    auto temp = data[{}];
    auto result = data[{}];"#,
            self.name,
            self.scratch_bytes,
            2 * WIDTH,
            3 * WIDTH,
            4 * WIDTH
        )?;
        for &b in self.buffers {
            let len = Self::length(b, "rows * width");
            writeln!(
                out,
                "    AscendC::GlobalTensor<float> gm_{b};\n    gm_{b}.SetGlobalBuffer({b}, {len});"
            )?;
        }
        out.push_str("    for (int64_t row = AscendC::GetBlockIdx(); row < rows; row += AscendC::GetBlockNum()) {\n        const int64_t base = row * width;\n");
        if self.centered {
            if self.moments() {
                out.push_str("        float pivot = 0.0f;\n");
            }
            out.push_str("        float mean = 0.0f;\n");
            chunk(out)?;
            load(out, "data", "gm_x[base+pos]")?;
            if self.moments() {
                writeln!(
                    out,
                    "            if (pos == 0) pivot = data.GetValue(0);\n            {SYNC}"
                )?;
                op(out, "Adds(aux, data, -pivot, valid)")?;
                accumulate(out, "aux", "mean")?;
            } else {
                accumulate(out, "data", "mean")?;
            }
            out.push_str("        mean /= float(width);\n");
        }
        out.push_str("        float squares = 0.0f;\n");
        chunk(out)?;
        if self.residual {
            load(out, "aux", "gm_x[base+pos]")?;
            load(out, "temp", "gm_residual[base+pos]")?;
            op(out, "Add(data, aux, temp, valid)")?;
            op(out, "DataCopyPad(gm_sum[base+pos], data, bytes)")?;
        } else if self.centered {
            writeln!(out, "            if (width > {WIDTH}) {{")?;
            load(out, "data", "gm_x[base+pos]")?;
            out.push_str("            }\n");
            if self.moments() {
                op(out, "Adds(temp, data, -pivot, valid)")?;
                op(out, "Adds(aux, temp, -mean, valid)")?;
            } else {
                op(out, "Adds(aux, data, -mean, valid)")?;
            }
        } else {
            load(out, "data", "gm_x[base+pos]")?;
        }
        let value = if self.centered { "aux" } else { "data" };
        op(out, &format!("Mul(temp, {value}, {value}, valid)"))?;
        accumulate(out, "temp", "squares")?;
        if self.moments() {
            writeln!(
                out,
                "        const AscendC::DataCopyExtParams scalar{{1, 4u, 0, 0, 0}};\n        result.SetValue(0, squares / float(width - correction));\n        {SYNC}"
            )?;
            if self.standard() {
                op(out, "Sqrt(work, result, 1)")?;
                op(out, "DataCopyPad(gm_stat[row], work, scalar)")?;
            } else {
                op(out, "DataCopyPad(gm_stat[row], result, scalar)")?;
            }
            writeln!(
                out,
                "        result.SetValue(0, width == 1 ? pivot : pivot + mean);\n        {SYNC}"
            )?;
            op(out, "DataCopyPad(gm_avg[row], result, scalar)")?;
            out.push_str("    }\n}\n");
            return Ok(());
        }
        writeln!(
            out,
            "        result.SetValue(0, squares / float(width) + eps);\n        {SYNC}\n        AscendC::Sqrt(work, result, 1);\n        {SYNC}\n        const float scale = 1.0f / work.GetValue(0);\n        {SYNC}"
        )?;
        chunk(out)?;
        writeln!(out, "            if (width > {WIDTH}) {{")?;
        load(
            out,
            "data",
            if self.residual {
                "gm_sum[base+pos]"
            } else {
                "gm_x[base+pos]"
            },
        )?;
        if self.centered {
            op(out, "Adds(aux, data, -mean, valid)")?;
        }
        out.push_str("            }\n");
        op(out, &format!("Muls(temp, {value}, scale, valid)"))?;
        let mut output = "temp";
        if self.has("weight") {
            load(out, "aux", "gm_weight[pos]")?;
            op(out, "Mul(data, temp, aux, valid)")?;
            output = "data";
        }
        if self.has("bias") {
            load(out, "aux", "gm_bias[pos]")?;
            op(out, "Add(temp, data, aux, valid)")?;
            output = "temp";
        }
        op(
            out,
            &format!("DataCopyPad(gm_y[base+pos], {output}, bytes)"),
        )?;
        out.push_str("        }\n    }\n}\n");
        Ok(())
    }
}
