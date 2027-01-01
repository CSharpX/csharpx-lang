//! Direct Euclidean distance and the in-place epilogue for the Gram route.
//! The latter consumes row norms, never a [batch, points, centers, depth] array.
use super::{Backend, E, Function, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const PARAMS: &str =
    "float* x, float* y, float* z, int32_t batches, int32_t rows, int32_t cols, int32_t mode";
const ARGS: &str = "x, y, z, batches, rows, cols, mode";
const WIDTH: usize = 1024;
const WARPS: usize = 4;
const SCRATCH: usize = (3 * WIDTH + 8) * 4;
const _: () = assert!(SCRATCH <= super::BUDGET);

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    L2Distance,
    L2Finish,
}

#[derive(Serialize)]
pub(in crate::gpu) struct DistancePlan {
    name: String,
    operation: Operation,
    dtype: &'static str,
    in_place_product: bool,
    elements_per_tile: usize,
    scratch_bytes: usize,
    line: usize,
}

impl DistancePlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, op, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let operation = match op {
            "gpu_tile_l2_distance" => Operation::L2Distance,
            "gpu_tile_l2_finish" => Operation::L2Finish,
            _ => return Ok(None),
        };
        ensure!(
            f.param_count == 7
                && args.len() == 7
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "expected ({PARAMS}) in declaration order"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation,
            dtype: "f32",
            in_place_product: operation == Operation::L2Finish,
            elements_per_tile: WIDTH,
            scratch_bytes: SCRATCH,
            line,
        }))
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        let finish = self.in_place_product;
        match backend {
            Backend::Cpu => {}
            Backend::AscendA2 => self.vector(out)?,
            _ => self.simt(out, backend)?,
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({PARAMS}, void* stream) {{"
        )?;
        out.push_str("    if (batches < 0 || rows < 0 || cols < 0 || mode < 0) return 1;\n");
        if finish {
            out.push_str("    if (mode > 1) return 1;\n    const int k = 1;\n");
        } else {
            out.push_str("    const int k = mode;\n");
        }
        out.push_str(r#"    if (!batches || !rows || !cols) return 0;
    if (batches > 2147483647 / rows || batches * rows > 2147483647 / cols ||
        k > 2147483647 / (batches * rows) || k > 2147483647 / (batches * cols)) return 1;
    const uintptr_t dst = reinterpret_cast<uintptr_t>(z), end = dst + sizeof(float) * (batches * rows * cols);
    if (!dst || (dst & 3u) || end < dst) return 1;
"#);
        for (v, d) in [("x", "rows"), ("y", "cols")] {
            writeln!(
                out,
                "    const uintptr_t p_{v} = reinterpret_cast<uintptr_t>({v}), e_{v} = p_{v} + sizeof(float) * (batches * {d} * k);\n    if (k && (!p_{v} || (p_{v} & 3u) || e_{v} < p_{v} || (p_{v} < end && dst < e_{v}))) return 1;"
            )?;
        }
        match backend {
            Backend::Cpu => {
                out.push_str(
                    r#"    (void)stream;
    for (int i = 0; i < batches * rows * cols; ++i) {
        int a = i / cols, b = a / rows * cols + i % cols;
"#,
                );
                if finish {
                    out.push_str(FINISH);
                } else {
                    out.push_str(
                        r#"        float sum = 0.0f;
        for (int j = 0; j < k; ++j) {
            float d = x[a*k+j] - y[b*k+j];
            sum += d*d;
        }
        z[i] = sqrtf(sum);
"#,
                    );
                }
                out.push_str("    }\n    return 0;\n");
            }
            Backend::AscendA2 => {
                let count = if finish {
                    "batches * rows"
                } else {
                    "batches * rows * cols"
                };
                writeln!(
                    out,
                    "    int blocks = {count};\n    gpu_{name}<<<blocks > 32 ? 32 : blocks, 0, stream>>>({ARGS});\n    return aclrtGetLastError(ACL_RT_THREAD_LEVEL);"
                )?;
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
                let per_block = if finish { WARPS * 32 } else { WARPS };
                writeln!(
                    out,
                    "    const int blocks = (batches * rows * cols - 1) / {per_block} + 1;\n    gpu_{name}<<<dim3(blocks > 65535 ? 65535 : blocks), dim3({}), 0, {stream}>>>({ARGS});\n    return {status};",
                    WARPS * 32
                )?;
            }
        }
        out.push_str("}\n");
        Ok(())
    }

    fn simt(&self, out: &mut String, backend: Backend) -> Result<()> {
        writeln!(out, "\n__global__ void gpu_{}({PARAMS}) {{", self.name)?;
        if self.in_place_product {
            out.push_str(r#"    for (int64_t i = int64_t(blockIdx.x) * blockDim.x + threadIdx.x; i < batches*rows*cols;
         i += int64_t(blockDim.x) * gridDim.x) {
        int a = int(i / cols), b = a / rows * cols + int(i % cols);
"#);
            out.push_str(FINISH);
        } else {
            let shuffle = if backend == Backend::Nvidia {
                "__shfl_xor_sync(0xffffffffu, sum, delta)"
            } else {
                "asc_shfl(sum, lane ^ delta, 32)"
            };
            writeln!(
                out,
                r#"    const int lane = int(threadIdx.x) & 31;
    for (int64_t i = (int64_t(blockIdx.x)*blockDim.x + threadIdx.x)/32; i < batches*rows*cols;
         i += int64_t(blockDim.x/32) * gridDim.x) {{
        const int a = int(i/cols), b = (a/rows)*cols + int(i%cols);
        float sum = 0.0f;
        for (int64_t j = lane; j < mode; j += 32) {{
            float d = x[a*mode+j] - y[b*mode+j];
            sum += d*d;
        }}
        for (int delta=16; delta>0; delta>>=1) sum += {shuffle};
        if (lane == 0) z[i] = sqrtf(sum);"#
            )?;
        }
        out.push_str("    }\n}\n");
        Ok(())
    }

    fn vector(&self, out: &mut String) -> Result<()> {
        let params = PARAMS.replace("float*", "__gm__ float*");
        let k = if self.in_place_product { "1" } else { "mode" };
        writeln!(
            out,
            r#"
__global__ __vector__ void gpu_{}({params}) {{
    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, {SCRATCH});
    auto u = tmp.Get<float>();
    auto v = u[{WIDTH}];
    auto t = u[{}];
    auto scalar = u[{}];
    AscendC::GlobalTensor<float> a, b, c;
    const int k = {k};
    if (k) {{
        a.SetGlobalBuffer(x, batches * rows * k);
        b.SetGlobalBuffer(y, batches * cols * k);
    }}
    c.SetGlobalBuffer(z, batches * rows * cols);
    const AscendC::DataCopyExtParams word{{1, 4, 0, 0, 0}};
    const AscendC::DataCopyPadExtParams<float> pad{{false, 0, 0, 0.0f}};
    const int tile = {WIDTH};"#,
            self.name,
            2 * WIDTH,
            3 * WIDTH
        )?;
        out.push_str(if self.in_place_product {
            VECTOR_FINISH
        } else {
            VECTOR_DIRECT
        });
        out.push_str("}\n");
        Ok(())
    }

    pub(super) fn mlir(&self, out: &mut String) -> Result<()> {
        out.push_str(include_str!("distance/shape.mlir"));
        if self.in_place_product {
            out.push_str("    %valid_mode = arith.cmpi ule, %mode, %step : index\n    cf.assert %valid_mode, \"expected distance squared flag\"\n    %k = arith.constant 1 : index\n");
        } else {
            out.push_str("    %k = arith.addi %mode, %lo : index\n");
        }
        out.push_str(
            r#"    scf.if %run {
      %l = arith.cmpi ule, %left, %limit : index
      %r = arith.cmpi ule, %right, %limit : index
      cf.assert %l, "distance points overflow"
      cf.assert %r, "distance centers overflow"
      %size = arith.muli %left, %cols : index
      %four = arith.constant 4 : index
      %empty = arith.cmpi eq, %k, %lo : index
"#,
        );
        for (arg, count, depth) in [(2, "size", "%step"), (0, "left", "%k"), (1, "right", "%k")] {
            writeln!(
                out,
                r#"      %n{arg} = arith.muli %{count}, {depth} : index
      %ok{arg} = arith.cmpi ule, %n{arg}, %limit : index
      cf.assert %ok{arg}, "distance dimensions overflow"
      %len{arg} = memref.dim %arg{arg}, %lo : memref<?xf32>
      %enough{arg} = arith.cmpi ule, %n{arg}, %len{arg} : index
      cf.assert %enough{arg}, "distance buffer too small"
      %bytes{arg} = arith.muli %n{arg}, %four : index
      %p{arg} = memref.extract_aligned_pointer_as_index %arg{arg} : memref<?xf32> -> index
      %end{arg} = arith.addi %p{arg}, %bytes{arg} : index
      %nowrap{arg} = arith.cmpi uge, %end{arg}, %p{arg} : index
      cf.assert %nowrap{arg}, "distance address overflow""#
            )?;
            if arg != 2 {
                writeln!(
                    out,
                    r#"      %before{arg} = arith.cmpi ule, %end{arg}, %p2 : index
      %after{arg} = arith.cmpi ule, %end2, %p{arg} : index
      %separate{arg} = arith.ori %before{arg}, %after{arg} : i1
      %safe{arg} = arith.ori %separate{arg}, %empty : i1
      cf.assert %safe{arg}, "distance input and output overlap""#
                )?;
            }
        }
        out.push_str(
            r#"      scf.for %i = %lo to %size step %step {
        %a = arith.divui %i, %cols : index
        %bi = arith.divui %a, %rows : index
        %col = arith.remui %i, %cols : index
        %j = arith.muli %bi, %cols : index
        %b = arith.addi %j, %col : index
"#,
        );
        out.push_str(if self.in_place_product {
            include_str!("distance/finish.mlir")
        } else {
            include_str!("distance/direct.mlir")
        });
        out.push_str("        memref.store %result, %arg2[%i] : memref<?xf32>\n      }\n    }\n");
        Ok(())
    }
}

const FINISH: &str = r#"        float d = (x[a] - 2.0f * z[i]) + y[b];
        d = d < 0.0f ? 0.0f : d;
        z[i] = mode ? d : sqrtf(d);
"#;

const VECTOR_DIRECT: &str = include_str!("distance/direct.hpp");
const VECTOR_FINISH: &str = include_str!("distance/finish.hpp");
