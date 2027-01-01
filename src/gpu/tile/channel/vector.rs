//! A2/A3 stream one contiguous spatial slice at a time. Scalar loads and
//! stores also use padded DMA so that adjacent rows may run on other cores.
use super::{ChannelPlan, Eval, Grad, Norm, Params, Result, TILE, Write};

const BARRIER: &str = "AscendC::PipeBarrier<PIPE_ALL>();";

fn op(out: &mut String, call: &str) -> Result<()> {
    writeln!(out, "            AscendC::{call};\n            {BARRIER}")?;
    Ok(())
}

fn read(out: &mut String, var: &str, src: &str) -> Result<()> {
    op(out, &format!("DataCopyPad(scalar, {src}, one, pad)"))?;
    writeln!(
        out,
        "            {var} = scalar.GetValue(0);\n            {BARRIER}"
    )?;
    Ok(())
}

fn write(out: &mut String, dst: &str, val: &str) -> Result<()> {
    writeln!(
        out,
        "            scalar.SetValue(0, {val});\n            {BARRIER}"
    )?;
    op(out, &format!("DataCopyPad({dst}, scalar, one)"))
}

fn accumulate(out: &mut String, src: &str, dst: &str) -> Result<()> {
    op(
        out,
        &format!("ReduceSum<float>(scalar, {src}, work, valid)"),
    )?;
    writeln!(
        out,
        "            {dst} += scalar.GetValue(0);\n            {BARRIER}"
    )?;
    Ok(())
}

fn inverse(out: &mut String) -> Result<()> {
    writeln!(
        out,
        "            scalar.SetValue(0, v + eps);\n            {BARRIER}"
    )?;
    op(out, "Sqrt(work, scalar, 1)")?;
    writeln!(
        out,
        "            const float inv = (flags & 4) && v == 0.0f && eps == 0.0f ? 0.0f : 1.0f / work.GetValue(0);\n            {BARRIER}"
    )?;
    Ok(())
}

impl ChannelPlan {
    fn slices(&self, out: &mut String, affine: bool, first: bool) -> Result<()> {
        out.push_str("        for (int slice = 0; slice < width / spatial; ++slice) {\n");
        if self.operation == Params {
            out.push_str("            const int64_t base = (slice * channels + row) * spatial;\n            const int64_t stat = groups ? base / spatial / (channels / groups) : row;\n");
            read(out, "const float mean", "gm_avg[stat]")?;
            read(out, "const float v", "gm_variance[stat]")?;
            inverse(out)?;
        } else {
            out.push_str("            const int64_t base = groups ? row * width + slice * spatial : (slice * channels + row) * spatial;\n");
            if affine {
                out.push_str("            const int64_t c = base / spatial % channels;\n            float w = 1.0f;\n            if (flags & 1) {\n");
                read(out, "w", "gm_weight[c]")?;
                out.push_str("            }\n");
                if self.operation != Grad {
                    out.push_str("            float b = 0.0f;\n            if (flags & 2) {\n");
                    read(out, "b", "gm_bias[c]")?;
                    out.push_str("            }\n");
                }
            }
        }
        writeln!(
            out,
            r#"            for (int64_t pos = 0; pos < spatial; pos += {TILE}) {{
            const int valid = spatial - pos < {TILE} ? int(spatial-pos) : {TILE};
            const AscendC::DataCopyExtParams bytes{{1, uint32_t(valid)*4u, 0, 0, 0}};"#
        )?;
        if !first {
            // The first pass may have held one complete row. In evaluation
            // backward there was no reduction pass at all.
            let eval = if self.operation == Grad {
                " || (flags & 8)"
            } else {
                ""
            };
            writeln!(
                out,
                "            if (width != spatial || spatial > {TILE}{eval}) {{"
            )?;
        }
        op(out, "DataCopyPad(data, gm_x[base+pos], bytes, pad)")?;
        if matches!(self.operation, Grad | Params) {
            op(out, "DataCopyPad(dy, gm_grad[base+pos], bytes, pad)")?;
        }
        if !first {
            out.push_str("            }\n");
        }
        Ok(())
    }

    pub(super) fn vector(&self, out: &mut String) -> Result<()> {
        writeln!(
            out,
            "\n__global__ __vector__ void gpu_{}({}) {{",
            self.name,
            self.parameters("__gm__ ")
        )?;
        self.shape(out)?;
        writeln!(
            out,
            r#"    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, {});
    auto data = tmp.Get<float>();
    auto dy = data[{TILE}];
    auto aux = data[{}];
    auto extra = data[{}];
    auto work = data[{}];
    auto scalar = data[{}];
    const AscendC::DataCopyExtParams one{{1, 4u, 0, 0, 0}};
    const AscendC::DataCopyPadExtParams<float> pad{{false, 0, 0, 0.0f}};"#,
            self.scratch_bytes,
            2 * TILE,
            3 * TILE,
            4 * TILE,
            5 * TILE
        )?;
        for b in self.buffers {
            writeln!(
                out,
                "    AscendC::GlobalTensor<float> gm_{b};\n    gm_{b}.SetGlobalBuffer({b}, {});",
                Self::len(b)
            )?;
        }
        out.push_str("    for (int64_t row = AscendC::GetBlockIdx(); row < rows; row += AscendC::GetBlockNum()) {\n");
        if self.operation == Params {
            out.push_str("        float scaleGrad = 0.0f, biasGrad = 0.0f;\n");
            self.slices(out, false, true)?;
            op(out, "Adds(aux, data, -mean, valid)")?;
            op(out, "Muls(extra, aux, inv, valid)")?;
            op(out, "Mul(aux, extra, dy, valid)")?;
            accumulate(out, "aux", "scaleGrad")?;
            accumulate(out, "dy", "biasGrad")?;
            out.push_str("            }\n        }\n");
            write(out, "gm_dw[row]", "scaleGrad")?;
            write(out, "gm_db[row]", "biasGrad")?;
            out.push_str("    }\n}\n");
            return Ok(());
        }
        if self.operation == Norm {
            out.push_str("        float pivot = 0.0f, shift = 0.0f, squares = 0.0f;\n");
            self.slices(out, false, true)?;
            writeln!(
                out,
                "            if (slice == 0 && pos == 0) pivot = data.GetValue(0);\n            {BARRIER}"
            )?;
            op(out, "Adds(aux, data, -pivot, valid)")?;
            accumulate(out, "aux", "shift")?;
            out.push_str("            }\n        }\n        shift /= float(width);\n        const float mean = pivot + shift;\n");
            self.slices(out, false, false)?;
            op(out, "Adds(aux, data, -pivot, valid)")?;
            op(out, "Adds(extra, aux, -shift, valid)")?;
            op(out, "Mul(aux, extra, extra, valid)")?;
            accumulate(out, "aux", "squares")?;
            out.push_str(
                "            }\n        }\n        const float v = squares / float(width);\n",
            );
            write(out, "gm_avg[row]", "mean")?;
            write(out, "gm_variance[row]", "v")?;
        } else {
            read(out, "const float mean", "gm_avg[row]")?;
            read(out, "const float v", "gm_variance[row]")?;
        }
        inverse(out)?;
        if self.operation == Grad {
            out.push_str("        float dMean = 0.0f, dDot = 0.0f;\n        if (!(flags & 8)) {\n");
            self.slices(out, true, true)?;
            // Accumulate d and d*z, keeping both input slices untouched
            // for a possible single-tile second pass.
            op(out, "Muls(extra, dy, w, valid)")?;
            accumulate(out, "extra", "dMean")?;
            op(out, "Adds(aux, data, -mean, valid)")?;
            op(out, "Muls(work, aux, inv, valid)")?;
            op(out, "Mul(aux, work, extra, valid)")?;
            accumulate(out, "aux", "dDot")?;
            out.push_str("            }\n        }\n        dMean /= float(width);\n        dDot /= float(width);\n        }\n");
        }
        self.slices(out, true, self.operation == Eval)?;
        match self.operation {
            Grad => {
                op(out, "Muls(extra, dy, w, valid)")?;
                out.push_str("            if (flags & 8) {\n");
                op(out, "Muls(aux, extra, inv, valid)")?;
                out.push_str("            } else {\n");
                op(out, "Adds(aux, extra, -dMean, valid)")?;
                op(out, "Adds(extra, data, -mean, valid)")?;
                op(out, "Muls(work, extra, inv, valid)")?;
                op(out, "Muls(extra, work, dDot, valid)")?;
                op(out, "Sub(work, aux, extra, valid)")?;
                op(out, "Muls(aux, work, inv, valid)")?;
                out.push_str("            }\n");
                op(out, "DataCopyPad(gm_dx[base+pos], aux, bytes)")?;
            }
            Norm => {
                op(out, "Adds(aux, data, -mean, valid)")?;
                op(out, "Muls(extra, aux, inv, valid)")?;
                op(out, "Muls(aux, extra, w, valid)")?;
                op(out, "Adds(extra, aux, b, valid)")?;
                op(out, "DataCopyPad(gm_y[base+pos], extra, bytes)")?;
            }
            Eval => {
                out.push_str("            const float scale = w * inv;\n");
                op(out, "Muls(aux, data, scale, valid)")?;
                op(out, "Adds(extra, aux, b - mean * scale, valid)")?;
                op(out, "DataCopyPad(gm_y[base+pos], extra, bytes)")?;
            }
            Params => unreachable!(),
        }
        out.push_str("            }\n        }\n    }\n}\n");
        Ok(())
    }
}
