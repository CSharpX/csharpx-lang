//! Channel normalization keeps the logical reduction row separate from the
//! physical [N,C,S] storage. BatchNorm visits one slice of S per sample.
//! InstanceNorm is GroupNorm with G == C. No transpose or expanded affine
//! tensor is needed, including for the two independent gradient reductions.
mod mlir;
mod vector;

use super::{Backend, E, Function, name, rows::RowPlan, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const TILE: usize = 2048;
// data, gradient, temporary, squared/product, workspace, scalar I/O
const SCRATCH: usize = (5 * TILE + 8) * 4;
const _: () = assert!(SCRATCH <= super::BUDGET);

#[derive(Clone, Copy, PartialEq, Serialize)]
enum Kind {
    #[serde(rename = "channel_norm")]
    Norm,
    #[serde(rename = "channel_eval")]
    Eval,
    #[serde(rename = "channel_grad")]
    Grad,
    #[serde(rename = "channel_param_grad")]
    Params,
}
use Kind::{Eval, Grad, Norm, Params};

#[derive(Serialize)]
pub(in crate::gpu) struct ChannelPlan {
    name: String,
    operation: Kind,
    dtype: &'static str,
    buffers: [&'static str; 6],
    elements_per_tile: usize,
    scratch_bytes: usize,
    line: usize,
}

impl ChannelPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, op, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let operation = match op {
            "gpu_tile_channel_norm" => Norm,
            "gpu_tile_channel_eval" => Eval,
            "gpu_tile_channel_grad" => Grad,
            "gpu_tile_channel_param_grad" => Params,
            _ => return Ok(None),
        };
        let buffers = match operation {
            Norm | Eval => ["x", "weight", "bias", "avg", "variance", "y"],
            Grad => ["x", "grad", "weight", "avg", "variance", "dx"],
            Params => ["x", "grad", "avg", "variance", "dw", "db"],
        };
        ensure!(
            f.param_count == 12
                && args.len() == f.param_count
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "expected channel buffers {buffers:?} followed by (int batch, int channels, int spatial, int groups, int flags, float eps) in declaration order"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation,
            dtype: "f32",
            buffers,
            elements_per_tile: TILE,
            scratch_bytes: SCRATCH,
            line,
        }))
    }

    fn is_output(&self, index: usize) -> bool {
        index
            >= match self.operation {
                Norm => 3,
                Eval | Grad => 5,
                Params => 4,
            }
    }

    fn len(buf: &str) -> &'static str {
        match buf {
            "weight" | "bias" | "dw" | "db" => "channels",
            "avg" | "variance" => "stats",
            _ => "count",
        }
    }

    fn parameters(&self, qualifier: &str) -> String {
        let buffers = self.buffers.map(|b| format!("{qualifier}float* {b}"));
        format!(
            "{}, int32_t batch, int32_t channels, int32_t spatial, int32_t groups, int32_t flags, float eps",
            buffers.join(", ")
        )
    }

    // Host launchers prove that every product fits before dispatch.
    fn shape(&self, out: &mut String) -> Result<()> {
        let channels_only = self.operation == Params;
        out.push_str("    const int stats = groups ? batch * groups : channels;\n");
        writeln!(
            out,
            "    const int rows = {};",
            if channels_only { "channels" } else { "stats" }
        )?;
        writeln!(
            out,
            "    const int count = batch * channels * spatial, width = count / rows;"
        )?;
        Ok(())
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        let params = self.parameters("");
        let args = format!(
            "{}, batch, channels, spatial, groups, flags, eps",
            self.buffers.join(", ")
        );
        match backend {
            Backend::Cpu => {}
            Backend::AscendA2 => self.vector(out)?,
            _ => {
                writeln!(out, "\n__global__ void gpu_{name}({params}) {{")?;
                self.shape(out)?;
                self.scalar_lanes(out, backend)?;
                out.push_str("}\n");
            }
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({params}, void* stream) {{"
        )?;
        out.push_str(
            r#"    if (batch < 0 || channels <= 0 || spatial <= 0 || groups < 0 ||
        (groups && channels % groups) || (flags & ~15) ||
        ((flags & 4) && groups != channels) || ((flags & 8) && groups)) return 1;
"#,
        );
        match self.operation {
            Norm => out.push_str("    if (flags & 8) return 1;\n"),
            Eval => out.push_str("    if (groups) return 1;\n"),
            _ => {}
        }
        out.push_str("    if (!batch) return 0;\n    if (batch > 2147483647 / channels / spatial) return 1;\n");
        self.shape(out)?;
        // Optional parameters use a valid, ignored input address. All
        // outputs must be disjoint from inputs and from one another.
        for (i, b) in self.buffers.iter().enumerate() {
            let len = Self::len(b);
            writeln!(
                out,
                "    const uintptr_t p{i} = reinterpret_cast<uintptr_t>({b}), e{i} = p{i} + sizeof(float) * {len};\n    if (!p{i} || e{i} < p{i}) return 1;"
            )?;
            if self.is_output(i) {
                for j in 0..i {
                    writeln!(out, "    if (p{i} < e{j} && p{j} < e{i}) return 1;")?;
                }
            }
        }
        match backend {
            Backend::Cpu => {
                self.scalar_lanes(out, backend)?;
                out.push_str("    return 0;\n");
            }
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
        out.push_str("}\n");
        Ok(())
    }

    fn start_scan(&self, out: &mut String) {
        out.push_str("        for (int64_t j = lane; j < width; j += lanes) {\n");
        if self.operation == Params {
            out.push_str("            const int64_t i = (j / spatial * channels + row) * spatial + j % spatial;\n            const int64_t stat = groups ? i / spatial / (channels / groups) : row;\n");
        } else {
            out.push_str("            const int64_t i = groups ? row * width + j : (j / spatial * channels + row) * spatial + j % spatial;\n");
        }
    }

    fn reduce(out: &mut String, backend: Backend, pair: bool) -> Result<()> {
        if backend != Backend::Cpu {
            RowPlan::reduce(out, backend, false)?;
            if pair {
                out.push_str(
                    "        const float firstSum = partial;\n        partial = second;\n",
                );
                RowPlan::reduce(out, backend, false)?;
                out.push_str("        second = partial;\n        partial = firstSum;\n");
            }
        }
        Ok(())
    }

    fn scalar_lanes(&self, out: &mut String, backend: Backend) -> Result<()> {
        let cpu = backend == Backend::Cpu;
        let op = self.operation;
        if cpu {
            out.push_str("    (void)stream;\n    const int lane = 0, lanes = 1;\n    for (int64_t row = 0; row < rows; ++row) {\n");
        } else {
            if op != Eval {
                let shared = if backend == Backend::Nvidia {
                    "__shared__"
                } else {
                    "__ubuf__"
                };
                writeln!(
                    out,
                    "    {shared} float work[8];\n    const int warpLane = int(threadIdx.x) & 31, warps = int(blockDim.x) / 32;"
                )?;
            }
            out.push_str("    const int lane = int(threadIdx.x), lanes = int(blockDim.x);\n    for (int64_t row = blockIdx.x; row < rows; row += gridDim.x) {\n");
        }
        if op == Params {
            out.push_str("        float partial = 0.0f, second = 0.0f;\n");
            self.start_scan(out);
            out.push_str(r#"            const float v = variance[stat];
            const float inv = (flags & 4) && v == 0.0f && eps == 0.0f ? 0.0f : 1.0f / sqrtf(v + eps);
            partial += ((x[i] - avg[stat]) * inv) * grad[i];
            second += grad[i];
        }
"#);
            Self::reduce(out, backend, true)?;
            out.push_str(
                "        if (lane == 0) { dw[row] = partial; db[row] = second; }\n    }\n",
            );
            return Ok(());
        }
        if op == Norm {
            if cpu {
                out.push_str("        double m = 0.0, m2 = 0.0;\n");
                self.start_scan(out);
                out.push_str("            const double delta = x[i] - m;\n            m += delta / (j+1);\n            m2 += delta * (x[i] - m);\n        }\n        const float mean = float(m), v = float(m2 / width);\n");
            } else {
                // Use shifted data in both reductions. E[x*x]-E[x]^2
                // loses the entire variance for large channel offsets.
                out.push_str("        const float pivot = x[groups ? row * width : row * spatial];\n        float partial = 0.0f;\n");
                self.start_scan(out);
                out.push_str("            partial += x[i] - pivot;\n        }\n");
                Self::reduce(out, backend, false)?;
                out.push_str("        const float shift = partial / float(width), mean = pivot + shift;\n        partial = 0.0f;\n");
                self.start_scan(out);
                out.push_str("            const float d = (x[i] - pivot) - shift;\n            partial += d*d;\n        }\n");
                Self::reduce(out, backend, false)?;
                out.push_str("        const float v = partial / float(width);\n");
            }
            out.push_str("        if (lane == 0) { avg[row] = mean; variance[row] = v; }\n");
        } else {
            out.push_str("        const float mean = avg[row], v = variance[row];\n");
        }
        out.push_str("        const float inv = (flags & 4) && v == 0.0f && eps == 0.0f ? 0.0f : 1.0f / sqrtf(v + eps);\n");
        if op == Grad {
            out.push_str(
                "        float partial = 0.0f, second = 0.0f;\n        if (!(flags & 8)) {\n",
            );
            self.start_scan(out);
            out.push_str(
                r#"            const int64_t c = i / spatial % channels;
            const float d = (flags & 1) ? grad[i] * weight[c] : grad[i];
            partial += d;
            second += d * ((x[i] - mean) * inv);
        }
"#,
            );
            Self::reduce(out, backend, true)?;
            out.push_str(
                "        partial /= float(width);\n        second /= float(width);\n        }\n",
            );
        }
        self.start_scan(out);
        out.push_str("            const int64_t c = i / spatial % channels;\n            const float w = (flags & 1) ? weight[c] : 1.0f;\n");
        match op {
            Grad => out.push_str("            const float d = grad[i] * w;\n            dx[i] = (flags & 8) ? d * inv : ((d - partial) - ((x[i] - mean) * inv) * second) * inv;\n"),
            Norm => out.push_str("            const float b = (flags & 2) ? bias[c] : 0.0f;\n            y[i] = ((x[i] - mean) * inv) * w + b;\n"),
            // Keep FP32 rounding before the final addition on the CPU.
            // The FP16 output may be on a tie in a half precision binade.
            Eval => out.push_str("            const float b = (flags & 2) ? bias[c] : 0.0f;\n            const float scale = inv * w;\n            const float offset = b - mean * scale;\n            const float product = x[i] * scale;\n            y[i] = product + offset;\n"),
            Params => unreachable!(),
        }
        out.push_str("        }\n    }\n");
        Ok(())
    }
}
