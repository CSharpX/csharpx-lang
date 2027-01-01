//! Fused feature normalization. Keep the physical row width, affine inputs
//! and optional residual output explicit, including in the reference MLIR.
mod mlir;
mod vector;

use super::{Backend, E, Function, name, rows::RowPlan, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const WIDTH: usize = 2048;
const CACHE: usize = 8;
const SCRATCH: usize = (4 * WIDTH + 8) * 4;
const _: () = assert!(SCRATCH <= super::BUDGET && WIDTH == 256 * CACHE);

#[derive(Serialize)]
pub(in crate::gpu) struct NormPlan {
    name: String,
    operation: &'static str,
    dtype: &'static str,
    buffers: &'static [&'static str],
    centered: bool,
    residual: bool,
    elements_per_tile: usize,
    simt_cached_per_lane: usize,
    scratch_bytes: usize,
    line: usize,
}

impl NormPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, op, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let buffers: &[&str] = match op {
            "gpu_tile_rms_norm" | "gpu_tile_layer_norm" => &["x", "y"],
            "gpu_tile_rms_norm_w" | "gpu_tile_layer_norm_w" => &["x", "weight", "y"],
            "gpu_tile_layer_norm_wb" => &["x", "weight", "bias", "y"],
            "gpu_tile_add_rms_norm" => &["x", "residual", "weight", "sum", "y"],
            "gpu_tile_var_mean" | "gpu_tile_std_mean" => &["x", "stat", "avg"],
            _ => return Ok(None),
        };
        let moments = buffers.contains(&"stat");
        let control = if moments {
            "int correction"
        } else {
            "float eps"
        };
        ensure!(
            f.param_count == buffers.len() + 3
                && args.len() == f.param_count
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "expected normalization buffers {buffers:?} followed by (int rows, int columns, {control}) in declaration order"
        );
        let centered = op.starts_with("gpu_tile_layer_") || moments;
        let residual = buffers.contains(&"residual");
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation: if op == "gpu_tile_std_mean" {
                "std_mean"
            } else if moments {
                "var_mean"
            } else if centered {
                "layer_norm"
            } else if residual {
                "add_rms_norm"
            } else {
                "rms_norm"
            },
            dtype: "f32",
            buffers,
            centered,
            residual,
            elements_per_tile: WIDTH,
            simt_cached_per_lane: CACHE,
            scratch_bytes: SCRATCH,
            line,
        }))
    }

    fn has(&self, buffer: &str) -> bool {
        self.buffers.contains(&buffer)
    }

    fn moments(&self) -> bool {
        self.has("stat")
    }

    fn standard(&self) -> bool {
        self.operation == "std_mean"
    }

    fn length(buffer: &str, count: &'static str) -> &'static str {
        match buffer {
            "weight" | "bias" => "width",
            "stat" | "avg" => "rows",
            _ => count,
        }
    }

    fn parameters(&self, qualifier: &str) -> String {
        let mut params = self
            .buffers
            .iter()
            .map(|b| format!("{qualifier}float* {b}"))
            .collect::<Vec<_>>();
        let last = if self.moments() {
            "int32_t correction"
        } else {
            "float eps"
        };
        params.push(format!("int32_t rows, int32_t width, {last}"));
        params.join(", ")
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        let params = self.parameters("");
        let last = if self.moments() { "correction" } else { "eps" };
        let args = format!("{}, rows, width, {last}", self.buffers.join(", "));
        match backend {
            Backend::Cpu => {}
            Backend::AscendA2 => self.vector(out)?,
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
        if self.moments() {
            out.push_str("    if (correction < 0 || correction > 1) return 1;\n");
        }
        out.push_str("    if (rows < 0 || width < 0) return 1;\n    if (!rows) return 0;\n    if (!width || rows > 2147483647 / width) return 1;\n");
        // Read-only buffers may be shared. A writable buffer must be fully
        // disjoint even if two starting addresses differ by just one byte.
        for (i, buf) in self.buffers.iter().enumerate() {
            let len = Self::length(buf, "(rows * width)");
            writeln!(
                out,
                "    const uintptr_t p{i} = reinterpret_cast<uintptr_t>({buf}), e{i} = p{i} + sizeof(float) * {len};\n    if (!p{i} || e{i} < p{i}) return 1;"
            )?;
            if matches!(*buf, "y" | "sum" | "stat" | "avg") {
                for j in 0..i {
                    writeln!(out, "    if (p{i} < e{j} && p{j} < e{i}) return 1;")?;
                }
            }
        }
        match backend {
            Backend::Cpu => self.cpu(out)?,
            Backend::AscendA2 => writeln!(
                out,
                "    gpu_{name}<<<rows > 8 ? 8 : rows, 0, stream>>>({args});\n    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);"
            )?,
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
                    "    const int lanes = width <= 32 ? 32 : width <= 64 ? 64 : width <= 128 ? 128 : 256;\n    gpu_{name}<<<dim3(rows > 65535 ? 65535 : rows), dim3(lanes), 0, {stream}>>>({args});\n    return {status};"
                )?;
            }
        }
        writeln!(out, "}}\n")?;
        Ok(())
    }

    fn affine(&self) -> &'static str {
        if self.has("bias") {
            " * weight[j] + bias[j]"
        } else if self.has("weight") {
            " * weight[j]"
        } else {
            ""
        }
    }

    fn cpu(&self, out: &mut String) -> Result<()> {
        out.push_str("    (void)stream;\n    for (int64_t row = 0; row < rows; ++row) {\n        const int64_t base = row * width;\n");
        if self.moments() {
            let result = if self.standard() {
                "sqrt(variance)"
            } else {
                "variance"
            };
            writeln!(
                out,
                r#"        double mean = 0.0, m2 = 0.0;
        for (int j = 0; j < width; ++j) {{
            const double value = x[base+j], delta = value - mean;
            mean += delta / (j+1);
            m2 += delta * (value - mean);
        }}
        const double variance = m2 / (width - correction);
        stat[row] = float({result});
        avg[row] = float(mean);
    }}
    return 0;"#
            )?;
            return Ok(());
        }
        let data = if self.residual {
            out.push_str("        for (int j = 0; j < width; ++j) sum[base+j] = x[base+j] + residual[base+j];\n");
            "sum"
        } else {
            "x"
        };
        let shift = if self.centered {
            out.push_str("        float mean = 0.0f;\n        for (int j = 0; j < width; ++j) mean += x[base+j];\n        mean /= float(width);\n");
            " - mean"
        } else {
            ""
        };
        writeln!(
            out,
            "        float squares = 0.0f;\n        for (int j = 0; j < width; ++j) {{\n            const float v = {data}[base+j]{shift};\n            squares += v * v;\n        }}\n        const float scale = 1.0f / sqrtf(squares / float(width) + eps);\n        for (int j = 0; j < width; ++j) y[base+j] = ({data}[base+j]{shift}) * scale{};\n    }}\n    return 0;",
            self.affine()
        )?;
        Ok(())
    }

    fn simt(&self, out: &mut String, backend: Backend) -> Result<()> {
        let shared = if backend == Backend::Nvidia {
            "__shared__"
        } else {
            "__ubuf__"
        };
        let read = if self.moments() {
            "(j == 0 ? pivot : x[base+j]) - pivot"
        } else if self.residual {
            "x[base+j] + residual[base+j]"
        } else {
            "x[base+j]"
        };
        let write = if self.residual {
            "sum[base+j] = value;"
        } else {
            ""
        };
        let accum = if self.centered {
            "value"
        } else {
            "value * value"
        };
        // Center first to avoid cancellation at large offsets. All lanes
        // consume the extra slot before the first multi-warp reduction.
        let (slots, setup) = if self.moments() {
            let (sync, broadcast) = if backend == Backend::Nvidia {
                ("__syncthreads()", "__shfl_sync(0xffffffffu, pivot, 0)")
            } else {
                ("asc_syncthreads()", "asc_shfl(pivot, 0, 32)")
            };
            (
                9,
                format!(
                    r#"
        float pivot = lane == 0 ? x[base] : 0.0f;
        if (warps == 1) pivot = {broadcast};
        else {{
            if (lane == 0) work[8] = pivot;
            {sync};
            pivot = work[8];
        }}"#
                ),
            )
        } else {
            (8, String::new())
        };
        writeln!(
            out,
            r#"    {shared} float work[{slots}];
    const int lane = int(threadIdx.x), warpLane = lane & 31;
    const int lanes = int(blockDim.x), warps = lanes / 32;
    const bool resident = width <= {CACHE} * lanes;
    for (int64_t row = blockIdx.x; row < rows; row += gridDim.x) {{
        const int64_t base = row * width;{setup}
        float held[{CACHE}];
        float partial = 0.0f;
        if (resident) {{
            #pragma unroll
            for (int h = 0; h < {CACHE}; ++h) {{
                const int j = lane + h * lanes;
                if (j < width) {{
                    const float value = {read};
                    held[h] = value;
                    {write}
                    partial += {accum};
                }}
            }}
        }} else {{
            for (int64_t j = lane; j < width; j += lanes) {{
                const float value = {read};
                {write}
                partial += {accum};
            }}
        }}"#
        )?;
        if self.centered {
            RowPlan::reduce(out, backend, false)?;
            let center = if self.moments() { " - pivot" } else { "" };
            writeln!(
                out,
                r#"        const float mean = partial / float(width);
        partial = 0.0f;
        if (resident) {{
            #pragma unroll
            for (int h = 0; h < {CACHE}; ++h) {{
                if (lane + h * lanes < width) {{
                    held[h] -= mean;
                    partial += held[h] * held[h];
                }}
            }}
        }} else {{
            for (int64_t j = lane; j < width; j += lanes) {{
                const float d = x[base+j]{center} - mean;
                partial += d * d;
            }}
        }}"#
            )?;
        }
        RowPlan::reduce(out, backend, false)?;
        if self.moments() {
            let result = if self.standard() {
                "sqrtf(variance)"
            } else {
                "variance"
            };
            writeln!(
                out,
                r#"        if (lane == 0) {{
            const float variance = partial / float(width - correction);
            stat[row] = {result};
            avg[row] = width == 1 ? pivot : pivot + mean;
        }}
    }}"#
            )?;
            return Ok(());
        }
        let affine = self.affine();
        // In the streaming residual path the lane reads back its own
        // intermediate. The same mapping is used on both sides of the reduction.
        let source = if self.centered {
            "(x[base+j] - mean)"
        } else if self.residual {
            "sum[base+j]"
        } else {
            "x[base+j]"
        };
        writeln!(
            out,
            r#"        const float scale = 1.0f / sqrtf(partial / float(width) + eps);
        if (resident) {{
            #pragma unroll
            for (int h = 0; h < {CACHE}; ++h) {{
                const int j = lane + h * lanes;
                if (j < width) y[base+j] = held[h] * scale{affine};
            }}
        }} else {{
            for (int64_t j = lane; j < width; j += lanes) y[base+j] = {source} * scale{affine};
        }}
    }}"#
        )?;
        Ok(())
    }
}
