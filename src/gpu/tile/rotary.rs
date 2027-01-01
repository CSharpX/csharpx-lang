//! Split-half and interleaved rotary embeddings. Tables contain one row per token
//! and are shared across heads and batches. A pair is always owned together.
mod mla;

use super::{Backend, E, Function, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const WIDTH: usize = 1024;
const SCRATCH: usize = 7 * WIDTH * 4;
// Two output halves plus 3*WIDTH local byte offsets. Reuse the two
// product buffers as the interleaved DMA source and destination.
const INTERLEAVED_SCRATCH: usize = 11 * WIDTH * 4;
const _: () = assert!(INTERLEAVED_SCRATCH <= super::BUDGET);
const PARAMS: &str =
    "float* x, float* cs, float* sn, float* y, int32_t rows, int32_t seq, int32_t width";
const ARGS: &str = "x, cs, sn, y, rows, seq, width";

#[derive(Serialize)]
pub(in crate::gpu) struct RotaryPlan {
    name: String,
    operation: &'static str,
    dtype: &'static str,
    layout: &'static str,
    pairs_per_tile: usize,
    scratch_bytes: usize,
    packed: bool,
    interleaved: bool,
    line: usize,
}

impl RotaryPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, symbol, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let (packed, interleaved) = match symbol {
            "gpu_tile_rotary" => (false, false),
            "gpu_tile_rotary_interleaved" => (false, true),
            "gpu_tile_mla_prepare" => (true, false),
            "gpu_tile_mla_prepare_interleaved" => (true, true),
            _ => return Ok(None),
        };
        let extra = if packed { mla::EXTRA } else { "" };
        ensure!(
            f.param_count == (if packed { 10 } else { 7 })
                && args.len() == f.param_count
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "expected ({PARAMS}{extra}) in declaration order"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation: if packed { "mla_prepare" } else { "rotary" },
            dtype: "f32",
            layout: match (packed, interleaved) {
                (false, false) => "split_half",
                (false, true) => "interleaved",
                (true, false) => "content_then_split_half",
                (true, true) => "content_then_interleaved",
            },
            packed,
            interleaved,
            pairs_per_tile: WIDTH,
            scratch_bytes: if interleaved {
                INTERLEAVED_SCRATCH
            } else {
                SCRATCH
            },
            line,
        }))
    }

    pub(super) fn mlir(&self, out: &mut String) {
        out.push_str(if self.interleaved {
            "    %interleaved = arith.constant true\n"
        } else {
            "    %interleaved = arith.constant false\n"
        });
        if self.packed {
            out.push_str(include_str!("rotary/packed.mlir"));
        } else {
            out.push_str("    %content = arith.constant 0 : index\n    %normalize = arith.constant false\n    %eps = arith.constant 0.0 : f32\n");
        }
        out.push_str(include_str!("rotary.mlir"));
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        let extra = if self.packed { mla::EXTRA } else { "" };
        let tail = if self.packed {
            ", content, normalize, eps"
        } else {
            ""
        };
        let count = if self.packed {
            "rows * (content + width)"
        } else {
            "rows * width"
        };
        match backend {
            Backend::Cpu => {}
            Backend::AscendA2 => self.vector(out, extra, count)?,
            _ => {
                writeln!(out, "\n__global__ void gpu_{name}({PARAMS}{extra}) {{")?;
                if self.packed {
                    mla::simt(out, backend, self.interleaved)?;
                } else {
                    self.pairs(
                        out,
                        "int64_t(blockIdx.x)*blockDim.x + threadIdx.x",
                        "int64_t(blockDim.x)*gridDim.x",
                    )?;
                }
                writeln!(out, "}}")?;
            }
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({PARAMS}{extra}, void* stream) {{"
        )?;
        out.push_str("    if (rows < 0 || seq < 0 || width < 0 || (width & 1)) return 1;\n");
        if self.packed {
            out.push_str(mla::CHECK);
        }
        let pitch = if self.packed {
            "(content + width)"
        } else {
            "width"
        };
        writeln!(
            out,
            "    if (!rows) return 0;\n    if (!seq || rows % seq || !width || rows > 2147483647 / {pitch}) return 1;"
        )?;
        for (i, buffer) in ["x", "cs", "sn", "y"].iter().enumerate() {
            let length = if i == 0 || i == 3 {
                count
            } else {
                "seq * (width / 2)"
            };
            writeln!(
                out,
                "    const uintptr_t p{i} = reinterpret_cast<uintptr_t>({buffer}), e{i} = p{i} + sizeof(float) * ({length});\n    if (!p{i} || e{i} < p{i}) return 1;"
            )?;
        }
        // Exactly in place is legal. Partial overlap can destroy a later pair.
        out.push_str("    if ((p0 != p3 && p0 < e3 && p3 < e0) || (p1 < e3 && p3 < e1) || (p2 < e3 && p3 < e2)) return 1;\n");
        match backend {
            Backend::Cpu => {
                out.push_str("    (void)stream;\n");
                if self.packed {
                    mla::cpu(out, self.interleaved);
                } else {
                    self.pairs(out, "0", "1")?;
                }
                out.push_str("    return 0;\n");
            }
            Backend::AscendA2 => writeln!(
                out,
                "    gpu_{name}<<<rows > 8 ? 8 : rows, 0, stream>>>({ARGS}{tail});\n    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);"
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
                let blocks = if self.packed {
                    "(rows - 1) / 8 + 1"
                } else {
                    "(rows * (width / 2) - 1) / 256 + 1"
                };
                writeln!(
                    out,
                    "    const int blocks = {blocks};\n    gpu_{name}<<<dim3(blocks > 65535 ? 65535 : blocks), dim3(256), 0, {stream}>>>({ARGS}{tail});\n    return {status};"
                )?;
            }
        }
        writeln!(out, "}}\n")?;
        Ok(())
    }

    fn pairs(&self, out: &mut String, start: &str, step: &str) -> Result<()> {
        let (left, gap) = if self.interleaved {
            ("2 * int(pair)", "1")
        } else {
            ("int(pair) + (int(pair) / span) * span", "span")
        };
        writeln!(
            out,
            r#"    const int span = width / 2;
    for (int64_t pair = {start}; pair < rows * span; pair += {step}) {{
        const int left = {left};
        const int coeff = int(pair) % (seq * span);
        const float a = x[left], b = x[left + {gap}];
        const float c = cs[coeff], s = sn[coeff];
        y[left] = a * c - b * s;
        y[left + {gap}] = a * s + b * c;
    }}"#
        )?;
        Ok(())
    }

    fn vector(&self, out: &mut String, extra: &str, count: &str) -> Result<()> {
        let scratch = self.scratch_bytes;
        let params = PARAMS.replace("float*", "__gm__ float*") + extra;
        let prepare = if self.packed { mla::VECTOR } else { "" };
        let start = if self.packed {
            "row * (content + width) + content"
        } else {
            "row * width"
        };
        writeln!(
            out,
            "\n__global__ __vector__ void gpu_{}({params}) {{",
            self.name
        )?;
        writeln!(
            out,
            "    AscendC::TPipe pipe;\n    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;\n    pipe.InitBuffer(tmp, {scratch});\n    const int span = width / 2;"
        )?;
        for (var, param, count) in [
            ("input", "x", count),
            ("cosine", "cs", "seq * span"),
            ("sine", "sn", "seq * span"),
            ("output", "y", count),
        ] {
            writeln!(
                out,
                "    AscendC::GlobalTensor<float> {var};\n    {var}.SetGlobalBuffer({param}, {count});"
            )?;
        }
        out.push_str("    auto a = tmp.Get<float>();\n");
        for (i, var) in ["b", "c", "s", "u", "v", "z"].iter().enumerate() {
            writeln!(out, "    auto {var} = a[{}];", (i + 1) * WIDTH)?;
        }
        if self.interleaved {
            writeln!(
                out,
                r#"    auto even = tmp.Get<uint32_t>()[8 * {WIDTH}];
    auto zip = tmp.Get<uint32_t>()[9 * {WIDTH}];
    for (int j = 0; j < span && j < {WIDTH}; ++j) {{
        even.SetValue(j, 8u * j);
        zip.SetValue(2*j, 4u * j);
        zip.SetValue(2*j+1, 4u * ({WIDTH} + j));
    }}
    AscendC::PipeBarrier<PIPE_ALL>();"#
            )?;
        }
        let position = if self.interleaved { "2*pos" } else { "pos" };
        writeln!(
            out,
            r#"    for (int64_t row = AscendC::GetBlockIdx(); row < rows; row += AscendC::GetBlockNum()) {{
{prepare}        for (int64_t pos = 0; pos < span; pos += {WIDTH}) {{
            const int valid = span - pos < {WIDTH} ? int(span - pos) : {WIDTH};
            const int at = int({start} + {position}), coeff = int(row % seq * span + pos);
            const AscendC::DataCopyExtParams bytes{{1, uint32_t(valid) * 4u, 0, 0, 0}};
            const AscendC::DataCopyPadExtParams<float> pad{{false, 0, 0, 0.0f}};"#
        )?;
        if self.interleaved {
            out.push_str("            const AscendC::DataCopyExtParams packed{1, uint32_t(valid) * 8u, 0, 0, 0};\n            AscendC::DataCopyPad(u, input[at], packed, pad);\n");
        } else {
            out.push_str("            AscendC::DataCopyPad(a, input[at], bytes, pad);\n            AscendC::DataCopyPad(b, input[at+span], bytes, pad);\n");
        }
        for (dst, src) in [("c", "cosine[coeff]"), ("s", "sine[coeff]")] {
            writeln!(
                out,
                "            AscendC::DataCopyPad({dst}, {src}, bytes, pad);"
            )?;
        }
        out.push_str("            AscendC::PipeBarrier<PIPE_ALL>();\n");
        if self.interleaved {
            out.push_str(
                r#"            AscendC::Gather(a, u, even, 0u, uint32_t(valid));
            AscendC::Gather(b, u, even, 4u, uint32_t(valid));
            AscendC::PipeBarrier<PIPE_ALL>();
"#,
            );
        }
        for (left, right, op, dest) in [("c", "s", "Sub", "at"), ("s", "c", "Add", "at+span")] {
            let output = if self.interleaved && op == "Add" {
                format!("z[{WIDTH}]")
            } else {
                "z".to_owned()
            };
            writeln!(
                out,
                r#"            AscendC::Mul(u, a, {left}, valid);
            AscendC::Mul(v, b, {right}, valid);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::{op}({output}, u, v, valid);
            AscendC::PipeBarrier<PIPE_ALL>();"#
            )?;
            if !self.interleaved {
                writeln!(
                    out,
                    "            AscendC::DataCopyPad(output[{dest}], z, bytes);\n            AscendC::PipeBarrier<PIPE_ALL>();"
                )?;
            }
        }
        if self.interleaved {
            out.push_str(
                r#"            AscendC::Gather(u, z, zip, 0u, uint32_t(2*valid));
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::DataCopyPad(output[at], u, packed);
            AscendC::PipeBarrier<PIPE_ALL>();
"#,
            );
        }
        out.push_str("        }\n    }\n}\n");
        Ok(())
    }
}
