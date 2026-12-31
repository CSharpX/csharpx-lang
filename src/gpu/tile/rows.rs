//! Shape-changing reductions and normalized rows. These use an explicit
//! operation in the checked IR so no scalar loop pattern matching is needed.
mod mlir;
mod vector;

use super::{Backend, E, Function, S, name};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const WIDTH: usize = 1024;
const LANES: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Sum,
    Mean,
    Softmax,
    LogSoftmax,
}

#[derive(Serialize)]
pub(in crate::gpu) struct RowPlan {
    name: String,
    dtype: &'static str,
    operation: Kind,
    passes: &'static [&'static str],
    elements_per_tile: usize,
    scratch_bytes: usize,
    simt_lanes: usize,
    simt_shared_bytes: usize,
    line: usize,
}

impl RowPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let mut stmt = &f.body;
        let mut line = 0;
        loop {
            match stmt {
                S::Located(at, inner) => {
                    line = *at;
                    stmt = inner;
                }
                S::Block(seq) if seq.len() == 1 => stmt = &seq[0],
                _ => break,
            }
        }
        let S::Expr(expr) = stmt else { return Ok(None) };
        let E::Call(id, args) = &expr.kind else {
            return Ok(None);
        };
        let operation = match functions[*id].external.as_deref() {
            Some("gpu_tile_row_sum") => Kind::Sum,
            Some("gpu_tile_row_mean") => Kind::Mean,
            Some("gpu_tile_row_softmax") => Kind::Softmax,
            Some("gpu_tile_row_log_softmax") => Kind::LogSoftmax,
            _ => return Ok(None),
        };
        ensure!(
            f.param_count == 4
                && args.len() == 4
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "expected (float* input, float* output, int rows, int columns) in declaration order"
        );
        // Reserve aligned regions for input, reduction workspace and result.
        // Normalization also needs shifted and exponentiated values.
        let normalize = matches!(operation, Kind::Softmax | Kind::LogSoftmax);
        let scratch_bytes = ((if normalize { 4 } else { 2 }) * WIDTH + 8) * 4;
        ensure!(
            scratch_bytes <= super::BUDGET,
            "row scratch budget exceeded"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            dtype: "f32",
            operation,
            passes: match operation {
                Kind::Sum => &["row_sum"],
                Kind::Mean => &["row_sum", "scale_by_width"],
                Kind::Softmax => &["row_max", "shift_exp_sum", "shift_exp_div"],
                Kind::LogSoftmax => &["row_max", "shift_exp_sum", "shift_sub_log_sum"],
            },
            elements_per_tile: WIDTH,
            scratch_bytes,
            simt_lanes: LANES,
            simt_shared_bytes: LANES * 4,
            line,
        }))
    }

    fn normalize(&self) -> bool {
        matches!(self.operation, Kind::Softmax | Kind::LogSoftmax)
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        let params = "float* v0, float* v1, int32_t v2, int32_t v3";
        match backend {
            Backend::AscendA2 => self.vector(out)?,
            Backend::Cpu => {}
            _ => {
                writeln!(out, "\n__global__ void gpu_{name}({params}) {{")?;
                self.simt(out, backend)?;
                writeln!(out, "}}")?;
            }
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({params}, void* stream) {{"
        )?;
        out.push_str("    if (v2 < 0 || v3 < 0) return 1;\n    if (!v2) return 0;\n    if (!v3 || v2 > 2147483647 / v3 || !v0 || !v1 || v0 == v1) return 1;\n");
        match backend {
            Backend::Cpu => self.cpu(out),
            Backend::AscendA2 => {
                writeln!(
                    out,
                    "    gpu_{name}<<<v2 > 8 ? 8 : v2, 0, stream>>>(v0, v1, v2, v3);"
                )?;
                writeln!(out, "    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);")?;
            }
            _ => {
                let (stream, status) = if backend == Backend::Nvidia {
                    (
                        "static_cast<cudaStream_t>(stream)",
                        "static_cast<int>(cudaGetLastError())",
                    )
                } else {
                    ("stream", "aclrtGetLastError(ACL_RT_THREAD_LEVEL)")
                };
                writeln!(
                    out,
                    "    gpu_{name}<<<dim3(v2 > 65535 ? 65535 : v2), dim3({LANES}), 0, {stream}>>>(v0, v1, v2, v3);\n    return {status};"
                )?;
            }
        }
        writeln!(out, "}}\n")?;
        Ok(())
    }

    fn cpu(&self, out: &mut String) {
        out.push_str("    (void)stream;\n    for (int64_t row = 0; row < v2; ++row) {\n        const int64_t base = row * v3;\n");
        if self.normalize() {
            out.push_str("        float peak = v0[base];\n        for (int j = 1; j < v3; ++j) peak = fmaxf(peak, v0[base+j]);\n        float sum = 0.0f;\n        for (int j = 0; j < v3; ++j) sum += expf(v0[base+j] - peak);\n");
        } else {
            out.push_str("        float sum = 0.0f;\n        for (int j = 0; j < v3; ++j) sum += v0[base+j];\n");
        }
        self.store(out, "int j = 0; j < v3; ++j", false);
        out.push_str("    }\n    return 0;\n");
    }

    fn store(&self, out: &mut String, iteration: &str, simt: bool) {
        let guard = if simt { "if (lane == 0) " } else { "" };
        match self.operation {
            Kind::Sum => out.push_str(&format!("        {guard}v1[row] = sum;\n")),
            Kind::Mean => out.push_str(&format!("        {guard}v1[row] = sum / float(v3);\n")),
            Kind::Softmax => out.push_str(&format!("        for ({iteration}) v1[base+j] = expf(v0[base+j] - peak) / sum;\n")),
            Kind::LogSoftmax => out.push_str(&format!("        const float logSum = logf(sum);\n        for ({iteration}) v1[base+j] = (v0[base+j] - peak) - logSum;\n")),
        }
    }

    fn simt(&self, out: &mut String, backend: Backend) -> Result<()> {
        let (shared, sync) = if backend == Backend::Nvidia {
            ("__shared__", "__syncthreads()")
        } else {
            ("__ubuf__", "asc_syncthreads()")
        };
        let iteration = "int64_t j = lane; j < v3; j += blockDim.x";
        writeln!(
            out,
            "    {shared} float work[{LANES}];\n    const int lane = int(threadIdx.x);"
        )?;
        out.push_str("    for (int64_t row = blockIdx.x; row < v2; row += gridDim.x) {\n        const int64_t base = row * v3;\n");
        if self.normalize() {
            writeln!(
                out,
                "        float hi = v0[base];\n        for ({iteration}) hi = fmaxf(hi, v0[base+j]);"
            )?;
            self.tree(out, sync, true)?;
            writeln!(out, "        const float peak = work[0];\n        {sync};")?;
        }
        let term = if self.normalize() {
            "expf(v0[base+j] - peak)"
        } else {
            "v0[base+j]"
        };
        writeln!(
            out,
            "        float partial = 0.0f;\n        for ({iteration}) partial += {term};"
        )?;
        self.tree(out, sync, false)?;
        out.push_str("        const float sum = work[0];\n");
        self.store(out, iteration, true);
        // A later row must not overwrite work[0] before peers have read it.
        writeln!(out, "        {sync};\n    }}")?;
        Ok(())
    }

    fn tree(&self, out: &mut String, sync: &str, maximum: bool) -> Result<()> {
        let (input, update) = if maximum {
            ("hi", "fmaxf(work[lane], work[lane+stride])")
        } else {
            ("partial", "work[lane] + work[lane+stride]")
        };
        writeln!(out, "        work[lane] = {input};\n        {sync};")?;
        writeln!(
            out,
            "        for (int stride = {}; stride; stride >>= 1) {{",
            LANES / 2
        )?;
        writeln!(
            out,
            "            if (lane < stride) work[lane] = {update};\n            {sync};\n        }}"
        )?;
        Ok(())
    }
}
