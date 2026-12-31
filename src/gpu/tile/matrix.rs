//! One row-major contraction. M, K, N survive binding, so an A2/A3 host
//! can select ACLNN directly without ever translating scalar thread indices.
use super::{Backend, E, Function, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const SIDE: usize = 16;
const OUTPUT: usize = 2 * SIDE;
const SHARED: usize = 2 * SIDE * OUTPUT * 4;

pub(super) fn lowering(backend: Backend) -> &'static str {
    match backend {
        Backend::Nvidia => "cuda-simt-matmul",
        Backend::Ascend => "ascend-simt-matmul",
        Backend::AscendA2 => "aclnnMm",
        Backend::Cpu => "host-matmul",
    }
}

#[derive(Serialize)]
pub(in crate::gpu) struct MatrixPlan {
    name: String,
    operation: &'static str,
    dtype: &'static str,
    accumulate: &'static str,
    layout: &'static str,
    shape_args_mkn: [usize; 3],
    simt_tile_mkn: [usize; 3],
    simt_threads_xy: [usize; 2],
    simt_register_tile_mn: [usize; 2],
    simt_shared_bytes: usize,
    line: usize,
}

impl MatrixPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, "gpu_tile_matmul", args)) = single_call(f, functions) else {
            return Ok(None);
        };
        ensure!(
            f.param_count == 6
                && args.len() == 6
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "expected (float* left, float* right, float* output, int rows, int depth, int columns) in declaration order"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation: "matmul",
            dtype: "f32",
            accumulate: "f32",
            layout: "row_major",
            shape_args_mkn: [3, 4, 5],
            simt_tile_mkn: [OUTPUT, SIDE, OUTPUT],
            simt_threads_xy: [SIDE, SIDE],
            simt_register_tile_mn: [2, 2],
            simt_shared_bytes: SHARED,
            line,
        }))
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        if backend == Backend::AscendA2 {
            writeln!(
                out,
                "// {name}: CSharpX host dispatch via aclnnMm (see gpu bindings)."
            )?;
            return Ok(());
        }
        let params = "float* a, float* b, float* c, int32_t m, int32_t k, int32_t n";
        if backend != Backend::Cpu {
            writeln!(out, "\n__global__ void gpu_{name}({params}) {{")?;
            self.simt(out, backend)?;
            writeln!(out, "}}")?;
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({params}, void* stream) {{"
        )?;
        // No output overlap is legal, even at unequal base addresses. Check
        // span end addresses before doing pointer arithmetic or launching.
        out.push_str(
            r#"    if (m < 0 || k < 0 || n < 0) return 1;
    if (!m || !n) return 0;
    if (!c || (k && (!a || !b)) || m > 2147483647 / n ||
        k > 2147483647 / m || k > 2147483647 / n) return 1;
    const uintptr_t x = reinterpret_cast<uintptr_t>(a), y = reinterpret_cast<uintptr_t>(b);
    const uintptr_t z = reinterpret_cast<uintptr_t>(c);
    const uintptr_t sx = uintptr_t(m) * k * 4, sy = uintptr_t(k) * n * 4, sz = uintptr_t(m) * n * 4;
    if (x + sx < x || y + sy < y || z + sz < z ||
        (k && ((x < z + sz && z < x + sx) || (y < z + sz && z < y + sy)))) return 1;
"#,
        );
        if backend == Backend::Cpu {
            // Keep the inner loop contiguous for both B and C.
            out.push_str(
                r#"    (void)stream;
    for (int row = 0; row < m; ++row) {
        float* dst = c + row * n;
        for (int col = 0; col < n; ++col) dst[col] = 0.0f;
        for (int p = 0; p < k; ++p) {
            const float v = a[row * k + p];
            for (int col = 0; col < n; ++col) dst[col] += v * b[p * n + col];
        }
    }
    return 0;
"#,
            );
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
                "    const int tiles = ((m - 1) / {OUTPUT} + 1) * ((n - 1) / {OUTPUT} + 1);"
            )?;
            writeln!(
                out,
                "    gpu_{name}<<<dim3(tiles > 65535 ? 65535 : tiles), dim3({SIDE}, {SIDE}), 0, {stream}>>>(a, b, c, m, k, n);\n    return {status};"
            )?;
        }
        writeln!(out, "}}\n")?;
        Ok(())
    }

    fn simt(&self, out: &mut String, backend: Backend) -> Result<()> {
        let (shared, barrier) = if backend == Backend::Nvidia {
            ("__shared__", "__syncthreads")
        } else {
            ("__ubuf__", "asc_syncthreads")
        };
        // Each lane loads two A and two B values. Reindex B loads across
        // 32 columns so a warp reads a single row. Both barriers are uniform.
        writeln!(
            out,
            r#"    constexpr int S = {SIDE}, T = {OUTPUT};
    {shared} float lhs[T * S];
    {shared} float rhs[S * T];
    const int x = threadIdx.x, y = threadIdx.y, lane = y * S + x;
    const int across = (n - 1) / T + 1, tiles = ((m - 1) / T + 1) * across;
    for (int64_t tile = blockIdx.x; tile < tiles; tile += gridDim.x) {{
        const int64_t r = (tile / across) * T, col = (tile % across) * T;
        const int64_t i = r + y, j = col + x;
        float c00 = 0, c01 = 0, c10 = 0, c11 = 0;
        for (int64_t p = 0; p < k; p += S) {{
            for (int q = lane; q < T * S; q += S * S) {{
                const int64_t ar = r + q / S, ac = p + q % S;
                const int64_t br = p + q / T, bc = col + q % T;
                lhs[q] = ar < m && ac < k ? a[ar * k + ac] : 0.0f;
                rhs[q] = br < k && bc < n ? b[br * n + bc] : 0.0f;
            }}
            {barrier}();
            for (int h = 0; h < S; ++h) {{
                const float a0 = lhs[y * S + h], a1 = lhs[(y + S) * S + h];
                const float b0 = rhs[h * T + x], b1 = rhs[h * T + x + S];
                c00 += a0 * b0; c01 += a0 * b1;
                c10 += a1 * b0; c11 += a1 * b1;
            }}
            {barrier}();
        }}
        if (i < m && j < n) c[i * n + j] = c00;
        if (i < m && j + S < n) c[i * n + j + S] = c01;
        if (i + S < m && j < n) c[(i + S) * n + j] = c10;
        if (i + S < m && j + S < n) c[(i + S) * n + j + S] = c11;
    }}"#
        )?;
        Ok(())
    }

    pub(super) fn mlir(&self, out: &mut String) -> Result<()> {
        out.push_str("    %zero = arith.constant 0 : i32\n    %lo = arith.constant 0 : index\n    %step = arith.constant 1 : index\n    %limit = arith.constant 2147483647 : index\n    %zero_f = arith.constant 0.0 : f32\n");
        for (i, dim) in ["m", "k", "n"].into_iter().enumerate() {
            let arg = self.shape_args_mkn[i];
            writeln!(
                out,
                "    %{dim}_ok = arith.cmpi sge, %arg{arg}, %zero : i32\n    cf.assert %{dim}_ok, \"negative matrix dimension {dim}\"\n    %{dim} = arith.index_castui %arg{arg} : i32 to index"
            )?;
        }
        out.push_str("    %elements = arith.muli %m, %n : index\n    %work = arith.cmpi ne, %elements, %lo : index\n    scf.if %work {\n");
        for (i, (rows, cols)) in [("m", "k"), ("k", "n"), ("m", "n")].into_iter().enumerate() {
            writeln!(
                out,
                "      %len{i} = arith.muli %{rows}, %{cols} : index\n      %fits{i} = arith.cmpi ule, %len{i}, %limit : index\n      cf.assert %fits{i}, \"matrix dimensions overflow\"\n      %cap{i} = memref.dim %arg{i}, %lo : memref<?xf32>\n      %ok{i} = arith.cmpi ule, %len{i}, %cap{i} : index\n      cf.assert %ok{i}, \"matrix buffer {i} too small\""
            )?;
        }
        out.push_str(
            r#"      scf.for %r = %lo to %m step %step {
        %ar = arith.muli %r, %k : index
        %cr = arith.muli %r, %n : index
        scf.for %j = %lo to %n step %step {
          %product = scf.for %p = %lo to %k step %step iter_args(%acc = %zero_f) -> (f32) {
            %a = arith.addi %ar, %p : index
            %br = arith.muli %p, %n : index
            %b = arith.addi %br, %j : index
            %va = memref.load %arg0[%a] : memref<?xf32>
            %vb = memref.load %arg1[%b] : memref<?xf32>
            %mul = arith.mulf %va, %vb : f32
            %next = arith.addf %acc, %mul : f32
            scf.yield %next : f32
          }
          %c = arith.addi %cr, %j : index
          memref.store %product, %arg2[%c] : memref<?xf32>
        }
      }
    }
"#,
        );
        Ok(())
    }
}
