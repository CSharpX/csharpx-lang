//! Per-output-channel symmetric INT8 packing and fused FP32 × INT8 projection.
//! Weights stay row-major [N,K]. Four input rows share a weight tile.
use super::{Backend, E, Function, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const WIDTH: usize = 1024;
const GROUP: usize = 4;
const WARPS: usize = 4;
const PACK: &str = "float* x, int8_t* q, float* scale, int32_t m, int32_t k";
const LINEAR: &str = "float* x, int8_t* q, float* scale, float* y, int32_t m, int32_t k, int32_t n";
const SCRATCH: usize = (3 * 4 + 2 + 1) * WIDTH + 32;
const _: () = assert!(SCRATCH <= super::BUDGET);

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Operation {
    QuantizeWeights,
    DequantLinear,
}

#[derive(Serialize)]
pub(in crate::gpu) struct QuantizedPlan {
    name: String,
    operation: Operation,
    weight_dtype: &'static str,
    scale_dtype: &'static str,
    elements_per_tile: usize,
    rows_per_weight: usize,
    scratch_bytes: usize,
    line: usize,
}

struct Span {
    ptr: &'static str,
    count: &'static str,
    bytes: usize,
    output: bool,
}

const fn span(ptr: &'static str, count: &'static str, bytes: usize, output: bool) -> Span {
    Span {
        ptr,
        count,
        bytes,
        output,
    }
}

const PACK_SPANS: &[Span] = &[
    span("x", "mk", 4, false),
    span("q", "mk", 1, true),
    span("scale", "m", 4, true),
];
const LINEAR_SPANS: &[Span] = &[
    span("x", "mk", 4, false),
    span("q", "nk", 1, false),
    span("scale", "n", 4, false),
    span("y", "mn", 4, true),
];

impl QuantizedPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, op, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let (operation, count, params) = match op {
            "gpu_tile_quantize_weights" => (Operation::QuantizeWeights, 5, PACK),
            "gpu_tile_dequant_linear" => (Operation::DequantLinear, 7, LINEAR),
            _ => return Ok(None),
        };
        ensure!(
            f.param_count == count
                && args.len() == count
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, a)| matches!(a.kind, E::Load(j) if i == j)),
            "expected ({params}) in declaration order"
        );
        let pack = operation == Operation::QuantizeWeights;
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation,
            weight_dtype: "i8",
            scale_dtype: "f32",
            elements_per_tile: WIDTH,
            rows_per_weight: if pack { 1 } else { GROUP },
            scratch_bytes: if pack { WIDTH * 5 + 32 } else { SCRATCH },
            line,
        }))
    }

    fn pack(&self) -> bool {
        self.operation == Operation::QuantizeWeights
    }
    fn spans(&self) -> &'static [Span] {
        if self.pack() {
            PACK_SPANS
        } else {
            LINEAR_SPANS
        }
    }

    fn checks(&self, out: &mut String) -> Result<()> {
        if self.pack() {
            out.push_str("    if (m < 0 || k < 0) return 1;\n    if (!m) return 0;\n");
        } else {
            out.push_str(
                "    if (m < 0 || k < 0 || n < 0) return 1;\n    if (!m || !n) return 0;\n",
            );
            out.push_str("    if (k > 2147483647 / n || m > 2147483647 / n) return 1;\n    const int nk = n*k, mn = m*n;\n");
        }
        out.push_str("    if (k > 2147483647 / m) return 1;\n    const int mk = m*k;\n");
        for (i, a) in self.spans().iter().enumerate() {
            let Span {
                ptr, count, bytes, ..
            } = a;
            writeln!(
                out,
                "    const uintptr_t p{i} = reinterpret_cast<uintptr_t>({ptr}), e{i} = p{i} + uintptr_t({count}) * {bytes}u;\n    if ({count} && (!p{i} || (p{i} % {bytes}u) || e{i} < p{i})) return 1;"
            )?;
            for (j, b) in self.spans()[..i].iter().enumerate() {
                if a.output || b.output {
                    writeln!(
                        out,
                        "    if ({count} && {} && p{i} < e{j} && p{j} < e{i}) return 1;",
                        b.count
                    )?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let (params, args, jobs) = if self.pack() {
            (PACK, "x, q, scale, m, k", "m")
        } else {
            (LINEAR, "x, q, scale, y, m, k, n", "((m-1)/4+1)*n")
        };
        let name = &self.name;
        let vector = backend == Backend::AscendA2;
        if backend != Backend::Cpu {
            let declaration = if vector {
                format!(
                    "__vector__ void gpu_{name}({})",
                    params
                        .replace("float*", "__gm__ float*")
                        .replace("int8_t*", "__gm__ int8_t*")
                )
            } else {
                format!("void gpu_{name}({params})")
            };
            writeln!(out, "\n__global__ {declaration} {{")?;
            let code = if vector {
                if self.pack() {
                    include_str!("quantized/pack_aiv.hpp")
                } else {
                    include_str!("quantized/linear_aiv.hpp")
                }
            } else if self.pack() {
                include_str!("quantized/pack_simt.hpp")
            } else {
                include_str!("quantized/linear_simt.hpp")
            };
            let shuffle = if backend == Backend::Nvidia {
                "__shfl_xor_sync(0xffffffffu, VALUE, delta)"
            } else {
                "asc_shfl(VALUE, lane ^ delta, 32)"
            };
            out.push_str(
                &code
                    .replace("SHUFFLE_PEAK", &shuffle.replace("VALUE", "peak"))
                    .replace("SHUFFLE_SUM", &shuffle.replace("VALUE", "acc[r]"))
                    .replace("TILE_WIDTH", &WIDTH.to_string())
                    .replace("TILE_BYTES", &self.scratch_bytes.to_string())
                    .replace("PACK_ONE", include_str!("quantized/round.hpp").trim_end()),
            );
            out.push_str("}\n");
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({params}, void* stream) {{"
        )?;
        self.checks(out)?;
        if backend == Backend::Cpu {
            out.push_str("    (void)stream;\n");
            if self.pack() {
                out.push_str(
                    &include_str!("quantized/pack_cpu.hpp")
                        .replace("PACK_ONE", include_str!("quantized/round.hpp").trim_end()),
                );
            } else {
                out.push_str(include_str!("quantized/linear_cpu.hpp"));
            }
            out.push_str("    return 0;\n");
        } else if vector {
            writeln!(
                out,
                "    const int jobs = {jobs};\n    gpu_{name}<<<jobs > 32 ? 32 : jobs, 0, stream>>>({args});\n    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);"
            )?;
        } else {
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
                "    const int blocks = ({jobs}-1)/{WARPS}+1;\n    gpu_{name}<<<dim3(blocks>65535 ? 65535 : blocks), dim3({}), 0, {stream}>>>({args});\n    return {status};",
                WARPS * 32
            )?;
        }
        out.push_str("}\n");
        Ok(())
    }

    pub(super) fn mlir(&self, out: &mut String) -> Result<()> {
        out.push_str("    %lo = arith.constant 0 : index\n    %one = arith.constant 1 : index\n    %limit = arith.constant 2147483647 : index\n    %zero = arith.constant 0.0 : f32\n");
        let axes: &[&str] = if self.pack() {
            &["m", "k"]
        } else {
            &["m", "k", "n"]
        };
        for (i, axis) in axes.iter().enumerate() {
            writeln!(
                out,
                "    %{axis} = arith.index_castui %arg{} : i32 to index\n    %valid_{axis} = arith.cmpi ule, %{axis}, %limit : index\n    cf.assert %valid_{axis}, \"negative quantized dimension\"",
                self.spans().len() + i
            )?;
        }
        out.push_str("    %mk = arith.muli %m, %k : index\n");
        if !self.pack() {
            out.push_str(
                "    %nk = arith.muli %n, %k : index\n    %mn = arith.muli %m, %n : index\n",
            );
        }
        let work = if self.pack() { "m" } else { "mn" };
        writeln!(
            out,
            "    %work = arith.cmpi ugt, %{work}, %lo : index\n    scf.if %work {{"
        )?;
        for (i, a) in self.spans().iter().enumerate() {
            let count = a.count;
            let bits = if a.bytes == 1 { "i8" } else { "f32" };
            writeln!(
                out,
                r#"      %fits{i} = arith.cmpi ule, %{count}, %limit : index
      cf.assert %fits{i}, "quantized dimensions overflow"
      %size{i} = memref.dim %arg{i}, %lo : memref<?x{bits}>
      %enough{i} = arith.cmpi uge, %size{i}, %{count} : index
      cf.assert %enough{i}, "quantized buffer too small"
      %unit{i} = arith.constant {} : index
      %length{i} = arith.muli %unit{i}, %{count} : index
      %p{i} = memref.extract_aligned_pointer_as_index %arg{i} : memref<?x{bits}> -> index
      %e{i} = arith.addi %p{i}, %length{i} : index
      %empty{i} = arith.cmpi eq, %{count}, %lo : index
      %nonnull{i} = arith.cmpi ne, %p{i}, %lo : index
      %rem{i} = arith.remui %p{i}, %unit{i} : index
      %aligned{i} = arith.cmpi eq, %rem{i}, %lo : index
      %nowrap{i} = arith.cmpi uge, %e{i}, %p{i} : index
      %checked{i} = arith.andi %aligned{i}, %nowrap{i} : i1
      %present{i} = arith.andi %checked{i}, %nonnull{i} : i1
      %ok{i} = arith.ori %empty{i}, %present{i} : i1
      cf.assert %ok{i}, "invalid quantized address""#,
                a.bytes
            )?;
            for (j, b) in self.spans()[..i].iter().enumerate() {
                if a.output || b.output {
                    writeln!(
                        out,
                        r#"      %lt{i}{j} = arith.cmpi ule, %e{i}, %p{j} : index
      %gt{i}{j} = arith.cmpi ule, %e{j}, %p{i} : index
      %apart{i}{j} = arith.ori %lt{i}{j}, %gt{i}{j} : i1
      %skip{i}{j} = arith.ori %empty{i}, %empty{j} : i1
      %safe{i}{j} = arith.ori %apart{i}{j}, %skip{i}{j} : i1
      cf.assert %safe{i}{j}, "overlapping quantized outputs""#
                    )?;
                }
            }
        }
        out.push_str(if self.pack() {
            include_str!("quantized/pack.mlir")
        } else {
            include_str!("quantized/linear.mlir")
        });
        out.push_str("    }\n");
        Ok(())
    }
}
