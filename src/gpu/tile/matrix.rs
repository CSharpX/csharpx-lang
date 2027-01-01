//! One row-major contraction. M, K, N survive binding, so an A2/A3 host
//! can select ACLNN directly without ever translating scalar thread indices.
mod mma;
use super::{Backend, E, Function, Type, name, single_call};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::fmt::Write;

const SIDE: usize = 16;
const OUTPUT: usize = 2 * SIDE;
const LEFT_TRANSPOSE_PITCH: usize = SIDE + 1;
const TRANSPOSE_PITCH: usize = OUTPUT + 2;
const WARPS: usize = SIDE * SIDE / 32;

pub(super) fn lowering(backend: Backend) -> &'static str {
    match backend {
        Backend::Nvidia => "cuda-simt-matmul",
        Backend::Ascend => "ascend-simt-matmul",
        Backend::AscendA2 => "aclnnMm",
        Backend::Cpu => "host-matmul",
    }
}

// The typed intrinsic chooses memory representation. All three matrix
// accesses use that representation. Shared tiles and accumulators stay FP32.
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Element {
    F32,
    F16,
    BF16,
}

impl Element {
    fn bytes(self) -> usize {
        if self == Self::F32 { 4 } else { 2 }
    }

    fn ir(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::F16 => "f16",
            Self::BF16 => "bf16",
        }
    }

    fn load(self, input: &str) -> String {
        if self == Self::F32 {
            input.to_owned()
        } else {
            format!("csxx_{}_f32({input})", self.ir())
        }
    }

    fn store(self, value: &str) -> String {
        if self == Self::F32 {
            value.to_owned()
        } else {
            format!("csxx_f32_{}({value})", self.ir())
        }
    }
}

#[derive(Serialize)]
pub(in crate::gpu) struct MatrixPlan {
    name: String,
    operation: &'static str,
    dtype: Element,
    element_bytes: usize,
    accumulate: &'static str,
    layout: &'static str,
    pub(super) left_transposed: bool,
    pub(super) right_transposed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    simt_single_row_columns_per_block: Option<usize>,
    shape_args_mkn: [usize; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    batch_count_args: Option<[usize; 2]>,
    // Per-operand [outer, inner] batch extents. The outermost dimension
    // cannot be folded into M when the opposite input also broadcasts.
    #[serde(skip_serializing_if = "Option::is_none")]
    batch_shape_args: Option<[[usize; 2]; 2]>,
    simt_tile_mkn: [usize; 3],
    simt_threads_xy: [usize; 2],
    simt_register_tile_mn: [usize; 2],
    simt_shared_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    cuda_mma: Option<mma::Layout>,
    line: usize,
}

impl MatrixPlan {
    pub(super) fn recognize(f: &Function, functions: &[Function]) -> Result<Option<Self>> {
        let Some((line, op, args)) = single_call(f, functions) else {
            return Ok(None);
        };
        let Some(suffix) = op.strip_prefix("gpu_tile_matmul") else {
            return Ok(None);
        };
        let (batch_axes, suffix) = if let Some(rest) = suffix.strip_prefix("_batch2") {
            (2, rest)
        } else if let Some(rest) = suffix.strip_prefix("_batch") {
            (1, rest)
        } else {
            (0, suffix)
        };
        let (layout, dtype, ty) = if let Some(mode) = suffix.strip_suffix("_bf16") {
            (mode, Element::BF16, Type::BFloat16)
        } else if let Some(mode) = suffix.strip_suffix("_f16") {
            (mode, Element::F16, Type::Half)
        } else {
            (suffix, Element::F32, Type::Float)
        };
        let (left_transposed, right_transposed) = match layout {
            "" => (false, false),
            "_t" => (false, true),
            "_lt" => (true, false),
            "_tt" => (true, true),
            _ => return Ok(None),
        };
        let count = 6 + 2 * batch_axes;
        ensure!(
            f.param_count == count
                && f.locals[..3]
                    .iter()
                    .all(|t| matches!(t, Type::Pointer(elem) if **elem == ty))
                && args.len() == count
                && args
                    .iter()
                    .enumerate()
                    .all(|(i, arg)| matches!(arg.kind, E::Load(j) if i == j)),
            "expected {count} arguments in declaration order with matching float, Half or BFloat16 buffers"
        );
        Ok(Some(Self {
            name: name(f)?.to_owned(),
            operation: match batch_axes {
                2 => "broadcast_matmul",
                1 => "batch_matmul",
                _ => "matmul",
            },
            dtype,
            element_bytes: dtype.bytes(),
            accumulate: "f32",
            layout: "row_major",
            left_transposed,
            right_transposed,
            simt_single_row_columns_per_block: right_transposed.then_some(WARPS),
            shape_args_mkn: [3, 4, 5],
            batch_count_args: (batch_axes == 1).then_some([6, 7]),
            batch_shape_args: (batch_axes == 2).then_some([[6, 7], [8, 9]]),
            simt_tile_mkn: [OUTPUT, SIDE, OUTPUT],
            simt_threads_xy: [SIDE, SIDE],
            simt_register_tile_mn: [2, 2],
            simt_shared_bytes: Self::shared_bytes(left_transposed, right_transposed),
            cuda_mma: (dtype != Element::F32).then(mma::layout),
            line,
        }))
    }

    pub(super) fn batched(&self) -> bool {
        self.batch_count_args.is_some() || self.broadcast()
    }

    pub(super) fn broadcast(&self) -> bool {
        self.batch_shape_args.is_some()
    }

    pub(super) fn reduced(&self) -> bool {
        self.dtype != Element::F32
    }

    pub(super) fn acl_type(&self) -> &'static str {
        match self.dtype {
            Element::F32 => "ACL_FLOAT",
            Element::F16 => "ACL_FLOAT16",
            Element::BF16 => "ACL_BF16",
        }
    }

    pub(super) fn emit(&self, out: &mut String, backend: Backend) -> Result<()> {
        let name = &self.name;
        if backend == Backend::AscendA2 {
            writeln!(
                out,
                "// {name}: CSharpX host dispatch via {} (see gpu bindings).",
                if self.broadcast() {
                    "aclnnMatmul"
                } else if self.batched() {
                    "aclnnBatchMatMul"
                } else {
                    "aclnnMm"
                }
            )?;
            return Ok(());
        }
        let scalar = if self.reduced() { "uint16_t" } else { "float" };
        let batch = self.batched();
        let suffix = if self.broadcast() {
            ", int32_t leftOuter, int32_t leftInner, int32_t rightOuter, int32_t rightInner"
        } else if batch {
            ", int32_t leftBatches, int32_t rightBatches"
        } else {
            ""
        };
        let params = format!(
            "{scalar}* a, {scalar}* b, {scalar}* c, int32_t m, int32_t k, int32_t n{suffix}"
        );
        if backend != Backend::Cpu {
            writeln!(out, "\n__global__ void gpu_{name}({params}) {{")?;
            if batch {
                self.batch_loop(out, false)?;
            }
            if self.right_transposed {
                self.matvec(out, backend)?;
            }
            if backend == Backend::Nvidia && self.reduced() {
                out.push_str("#if defined(__CUDA_ARCH__) && __CUDA_ARCH__ >= 800\n");
                self.mma(out)?;
                out.push_str("#else\n");
                self.simt(out, backend)?;
                out.push_str("#endif\n");
            } else {
                self.simt(out, backend)?;
            }
            if batch {
                out.push_str("    }\n");
            }
            writeln!(out, "}}")?;
        }
        writeln!(
            out,
            "\nextern \"C\" int gpu_launch_{name}({params}, void* stream) {{"
        )?;
        // No output overlap is legal, even at unequal base addresses. Check
        // span end addresses before doing pointer arithmetic or launching.
        out.push_str("    if (m < 0 || k < 0 || n < 0) return 1;\n");
        if self.broadcast() {
            // Once broadcastability has been proved, the cardinality of
            // either input prefix is bounded by the output prefix.
            out.push_str(
                r#"    if (leftOuter < 0 || leftInner < 0 || rightOuter < 0 || rightInner < 0 ||
        (leftOuter != rightOuter && leftOuter != 1 && rightOuter != 1) ||
        (leftInner != rightInner && leftInner != 1 && rightInner != 1)) return 1;
    const int outer = leftOuter == 1 ? rightOuter : leftOuter;
    const int inner = leftInner == 1 ? rightInner : leftInner;
    if (!m || !n || !outer || !inner) return 0;
    if (outer > 2147483647 / inner) return 1;
    const int batches = outer * inner;
    const int leftBatches = leftOuter * leftInner, rightBatches = rightOuter * rightInner;
"#,
            );
        } else if batch {
            out.push_str(
                r#"    if (leftBatches < 0 || rightBatches < 0 ||
        (leftBatches != rightBatches && leftBatches != 1 && rightBatches != 1)) return 1;
    const int batches = leftBatches == 1 ? rightBatches : leftBatches;
"#,
            );
        } else {
            out.push_str("    constexpr int batches = 1, leftBatches = 1, rightBatches = 1;\n");
        }
        out.push_str(
            r#"    if (!m || !n || !batches) return 0;
    if (!c || (k && (!a || !b)) || m > 2147483647 / n / batches ||
        k > 2147483647 / m / leftBatches || k > 2147483647 / n / rightBatches) return 1;
    const uintptr_t x = reinterpret_cast<uintptr_t>(a), y = reinterpret_cast<uintptr_t>(b);
    const uintptr_t z = reinterpret_cast<uintptr_t>(c);
    const uintptr_t sx = uintptr_t(m) * k * leftBatches * sizeof(*a);
    const uintptr_t sy = uintptr_t(k) * n * rightBatches * sizeof(*b);
    const uintptr_t sz = uintptr_t(m) * n * batches * sizeof(*c);
    if (z % sizeof(*c) || (k && (x % sizeof(*a) || y % sizeof(*b))) ||
        x + sx < x || y + sy < y || z + sz < z ||
        (k && ((x < z + sz && z < x + sx) || (y < z + sz && z < y + sy)))) return 1;
"#,
        );
        if backend == Backend::Cpu && batch {
            self.batch_loop(out, true)?;
        }
        let left = if self.left_transposed {
            "a[p * m + row]"
        } else {
            "a[row * k + p]"
        };
        if backend == Backend::Cpu && self.right_transposed {
            let a = self.dtype.load(left);
            let b = self.dtype.load("b[col * k + p]");
            let result = self.dtype.store("acc");
            writeln!(
                out,
                r#"    (void)stream;
    for (int row = 0; row < m; ++row) {{
        for (int col = 0; col < n; ++col) {{
            float acc = 0.0f;
            for (int p = 0; p < k; ++p) acc += {a} * {b};
            c[row * n + col] = {result};
        }}
    }}
"#
            )?;
        } else if backend == Backend::Cpu && self.reduced() {
            // Accumulate in chunks to avoid an extra matrix-sized allocation.
            // Never round the running sum into the destination between K steps.
            let a = self.dtype.load(left);
            let b = self.dtype.load("b[p * n + col + j]");
            let result = self.dtype.store("acc[j]");
            writeln!(
                out,
                r#"    (void)stream;
    for (int row = 0; row < m; ++row) {{
        for (int64_t col = 0; col < n; col += 64) {{
            const int width = n - col < 64 ? int(n - col) : 64;
            float acc[64] = {{}};
            for (int p = 0; p < k; ++p) {{
                const float v = {a};
                for (int j = 0; j < width; ++j) acc[j] += v * {b};
            }}
            for (int j = 0; j < width; ++j) c[row * n + col + j] = {result};
        }}
    }}
"#
            )?;
        } else if backend == Backend::Cpu {
            // Keep the inner loop contiguous for both B and C.
            writeln!(
                out,
                r#"    (void)stream;
    for (int row = 0; row < m; ++row) {{
        float* dst = c + row * n;
        for (int col = 0; col < n; ++col) dst[col] = 0.0f;
        for (int p = 0; p < k; ++p) {{
            const float v = {left};
            for (int col = 0; col < n; ++col) dst[col] += v * b[p * n + col];
        }}
    }}
"#,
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
            let single = if self.right_transposed {
                format!("m == 1 ? (n - 1) / {WARPS} + 1 : ")
            } else {
                String::new()
            };
            writeln!(
                out,
                "    const int tiles = {single}((m - 1) / {OUTPUT} + 1) * ((n - 1) / {OUTPUT} + 1);"
            )?;
            let (grid, extra) = if batch {
                out.push_str("    const int gx = tiles > 65535 ? 65535 : tiles;\n    const int gy = batches > 65535 / gx ? 65535 / gx : batches;\n");
                let axes = if self.broadcast() {
                    ", leftOuter, leftInner, rightOuter, rightInner"
                } else {
                    ", leftBatches, rightBatches"
                };
                ("gx, gy", axes)
            } else {
                ("tiles > 65535 ? 65535 : tiles", "")
            };
            writeln!(
                out,
                "    gpu_{name}<<<dim3({grid}), dim3({SIDE}, {SIDE}), 0, {stream}>>>(a, b, c, m, k, n{extra});\n    return {status};"
            )?;
        }
        if backend == Backend::Cpu {
            if batch {
                out.push_str("    }\n");
            }
            out.push_str("    return 0;\n");
        }
        writeln!(out, "}}\n")?;
        Ok(())
    }

    fn batch_loop(&self, out: &mut String, cpu: bool) -> Result<()> {
        let (start, step) = if cpu {
            ("0", "1")
        } else {
            ("blockIdx.y", "gridDim.y")
        };
        if !cpu && self.broadcast() {
            out.push_str(
                r#"    const int inner = leftInner == 1 ? rightInner : leftInner;
    const int batches = (leftOuter == 1 ? rightOuter : leftOuter) * inner;
"#,
            );
        } else if !cpu {
            out.push_str(
                "    const int batches = leftBatches == 1 ? rightBatches : leftBatches;\n",
            );
        }
        writeln!(
            out,
            r#"    auto allA = a, allB = b, allC = c;
    for (int64_t batch = {start}; batch < batches; batch += {step}) {{"#
        )?;
        if self.broadcast() {
            out.push_str(
                r#"        const int64_t batchRow = batch / inner, batchCol = batch % inner;
        const int64_t aBatch = (leftOuter == 1 ? 0 : batchRow * leftInner) + (leftInner == 1 ? 0 : batchCol);
        const int64_t bBatch = (rightOuter == 1 ? 0 : batchRow * rightInner) + (rightInner == 1 ? 0 : batchCol);
        auto a = k ? allA + aBatch * m * k : allA;
        auto b = k ? allB + bBatch * k * n : allB;
"#,
            );
        } else {
            out.push_str(
                r#"        auto a = k && leftBatches != 1 ? allA + batch * m * k : allA;
        auto b = k && rightBatches != 1 ? allB + batch * k * n : allB;
"#,
            );
        }
        writeln!(out, "        auto c = allC + batch * m * n;")?;
        Ok(())
    }

    // A single decode token has only one useful output row. One complete
    // warp per output column reads contiguous K, without a transpose buffer.
    // All lanes, including those beyond K, participate in every shuffle.
    fn matvec(&self, out: &mut String, backend: Backend) -> Result<()> {
        let done = if self.batched() { "continue" } else { "return" };
        let a = self.dtype.load("a[p]");
        let b = self.dtype.load("b[col * k + p]");
        let result = self.dtype.store("acc");
        let shuffle = if backend == Backend::Nvidia {
            "__shfl_xor_sync(0xffffffffu, acc, delta)"
        } else {
            "asc_shfl(acc, lane ^ delta, 32)"
        };
        writeln!(
            out,
            r#"    if (m == 1) {{
        const int tid = threadIdx.y * {SIDE} + threadIdx.x;
        const int lane = tid & 31, warp = tid / 32;
        for (int64_t col = int64_t(blockIdx.x) * {WARPS} + warp; col < n; col += int64_t(gridDim.x) * {WARPS}) {{
            float acc = 0.0f;
            for (int64_t p = lane; p < k; p += 32) acc += {a} * {b};
            for (int delta = 16; delta; delta /= 2) acc += {shuffle};
            if (!lane) c[col] = {result};
        }}
        {done};
    }}"#
        )?;
        Ok(())
    }

    // A stored [K,M] input is read along M. Restore logical [M,K] in
    // local memory so both SIMT and MMA retain the same contraction loop.
    fn left_indices(&self) -> (&'static str, &'static str, &'static str) {
        if self.left_transposed {
            ("q % T", "q / T", "a[ac * m + ar]")
        } else {
            ("q / S", "q % S", "a[ar * k + ac]")
        }
    }

    fn pitches(left: bool, right: bool) -> (usize, usize) {
        // A transposed warp writes 32 consecutive rows. An odd pitch
        // keeps those writes in distinct 32-bit banks.
        (
            if left { LEFT_TRANSPOSE_PITCH } else { SIDE },
            if right { TRANSPOSE_PITCH } else { OUTPUT },
        )
    }

    fn shared_bytes(left: bool, right: bool) -> usize {
        let (a, b) = Self::pitches(left, right);
        (a * OUTPUT + b * SIDE) * 4
    }

    // K is the fast axis for a stored [N,K] weight. Each half-warp
    // reads sixteen consecutive scalars, including for the MMA kernel.
    fn right_indices(&self) -> (&'static str, &'static str, &'static str) {
        if self.right_transposed {
            ("q % S", "q / S", "b[bc * k + br]")
        } else {
            ("q / T", "q % T", "b[br * n + bc]")
        }
    }

    fn simt(&self, out: &mut String, backend: Backend) -> Result<()> {
        let (shared, barrier) = if backend == Backend::Nvidia {
            ("__shared__", "__syncthreads")
        } else {
            ("__ubuf__", "asc_syncthreads")
        };
        let (am, ak, source) = self.left_indices();
        let a = self.dtype.load(source);
        let (bk, bn, source) = self.right_indices();
        let b = self.dtype.load(source);
        // A two-float skew separates even and odd banks when two
        // half-warps scatter a pair of rows into transposed shared memory.
        let (left_pitch, pitch) = Self::pitches(self.left_transposed, self.right_transposed);
        let [r00, r01, r10, r11] = ["c00", "c01", "c10", "c11"].map(|v| self.dtype.store(v));
        // Each lane loads two A and two B values. Both barriers are uniform.
        writeln!(
            out,
            r#"    constexpr int S = {SIDE}, T = {OUTPUT}, P = {pitch}, L = {left_pitch};
    {shared} float lhs[T * L];
    {shared} float rhs[S * P];
    const int x = threadIdx.x, y = threadIdx.y, lane = y * S + x;
    const int across = (n - 1) / T + 1, tiles = ((m - 1) / T + 1) * across;
    for (int64_t tile = blockIdx.x; tile < tiles; tile += gridDim.x) {{
        const int64_t r = (tile / across) * T, col = (tile % across) * T;
        const int64_t i = r + y, j = col + x;
        float c00 = 0, c01 = 0, c10 = 0, c11 = 0;
        for (int64_t p = 0; p < k; p += S) {{
            for (int q = lane; q < T * S; q += S * S) {{
                const int64_t ar = r + {am}, ac = p + {ak};
                const int64_t br = p + {bk}, bc = col + {bn};
                lhs[({am}) * L + {ak}] = ar < m && ac < k ? {a} : 0.0f;
                rhs[({bk}) * P + {bn}] = br < k && bc < n ? {b} : 0.0f;
            }}
            {barrier}();
            for (int h = 0; h < S; ++h) {{
                const float a0 = lhs[y * L + h], a1 = lhs[(y + S) * L + h];
                const float b0 = rhs[h * P + x], b1 = rhs[h * P + x + S];
                c00 += a0 * b0; c01 += a0 * b1;
                c10 += a1 * b0; c11 += a1 * b1;
            }}
            {barrier}();
        }}
        if (i < m && j < n) c[i * n + j] = {r00};
        if (i < m && j + S < n) c[i * n + j + S] = {r01};
        if (i + S < m && j < n) c[(i + S) * n + j] = {r10};
        if (i + S < m && j + S < n) c[(i + S) * n + j + S] = {r11};
    }}"#
        )?;
        Ok(())
    }

    fn mlir_axis(
        out: &mut String,
        axis: &str,
        result: &str,
        left: usize,
        right: usize,
    ) -> Result<()> {
        writeln!(
            out,
            r#"    %a{axis} = arith.index_cast %arg{left} : i32 to index
    %b{axis} = arith.index_cast %arg{right} : i32 to index
    %validL{axis} = arith.cmpi sge, %a{axis}, %lo : index
    %validR{axis} = arith.cmpi sge, %b{axis}, %lo : index
    %valid{axis} = arith.andi %validL{axis}, %validR{axis} : i1
    cf.assert %valid{axis}, "negative batch count"
    %aSingle{axis} = arith.cmpi eq, %a{axis}, %step : index
    %bSingle{axis} = arith.cmpi eq, %b{axis}, %step : index
    %same{axis} = arith.cmpi eq, %a{axis}, %b{axis} : index
    %single{axis} = arith.ori %aSingle{axis}, %bSingle{axis} : i1
    %compatible{axis} = arith.ori %single{axis}, %same{axis} : i1
    cf.assert %compatible{axis}, "incompatible matrix batches"
    %{result} = arith.select %aSingle{axis}, %b{axis}, %a{axis} : index"#
        )?;
        Ok(())
    }

    pub(super) fn mlir(&self, out: &mut String) -> Result<()> {
        let element = self.dtype.ir();
        out.push_str("    %zero = arith.constant 0 : i32\n    %lo = arith.constant 0 : index\n    %step = arith.constant 1 : index\n    %limit = arith.constant 2147483647 : index\n    %zero_f = arith.constant 0.0 : f32\n");
        for (i, dim) in ["m", "k", "n"].into_iter().enumerate() {
            let arg = self.shape_args_mkn[i];
            writeln!(
                out,
                "    %{dim}_ok = arith.cmpi sge, %arg{arg}, %zero : i32\n    cf.assert %{dim}_ok, \"negative matrix dimension {dim}\"\n    %{dim} = arith.index_castui %arg{arg} : i32 to index"
            )?;
        }
        if let Some([a, b]) = self.batch_shape_args {
            Self::mlir_axis(out, "Outer", "outOuter", a[0], b[0])?;
            Self::mlir_axis(out, "Inner", "outInner", a[1], b[1])?;
            out.push_str(
                r#"    %aCount = arith.muli %aOuter, %aInner : index
    %bCount = arith.muli %bOuter, %bInner : index
    %batches = arith.muli %outOuter, %outInner : index
"#,
            );
        } else if let Some([left, right]) = self.batch_count_args {
            Self::mlir_axis(out, "Count", "batches", left, right)?;
        } else {
            out.push_str(
                r#"    %aCount = arith.constant 1 : index
    %bCount = arith.constant 1 : index
    %batches = arith.constant 1 : index
"#,
            );
        }
        out.push_str(
            r#"    %nonempty = arith.cmpi ne, %batches, %lo : index
    %elements = arith.muli %m, %n : index
    %matrix = arith.cmpi ne, %elements, %lo : index
    %work = arith.andi %matrix, %nonempty : i1
    scf.if %work {
      %prefix_fits = arith.cmpi ule, %batches, %limit : index
      cf.assert %prefix_fits, "matrix batch product exceeds int32"
"#,
        );
        for (i, (rows, cols, count)) in [
            ("m", "k", "aCount"),
            ("k", "n", "bCount"),
            ("m", "n", "batches"),
        ]
        .into_iter()
        .enumerate()
        {
            writeln!(
                out,
                r#"      %len{i} = arith.muli %{rows}, %{cols} : index
      %fits{i} = arith.cmpi ule, %len{i}, %limit : index
      cf.assert %fits{i}, "matrix dimensions overflow"
      %total{i} = arith.muli %len{i}, %{count} : index
      %range{i} = arith.cmpi ule, %total{i}, %limit : index
      cf.assert %range{i}, "batched matrix exceeds int32"
      %cap{i} = memref.dim %arg{i}, %lo : memref<?x{element}>
      %ok{i} = arith.cmpi ule, %total{i}, %cap{i} : index
      cf.assert %ok{i}, "matrix buffer {i} too small""#
            )?;
        }
        out.push_str("      scf.for %batch = %lo to %batches step %step {\n");
        if self.broadcast() {
            out.push_str(
                r#"        %outer = arith.divui %batch, %outInner : index
        %inner = arith.remui %batch, %outInner : index
"#,
            );
            for (side, pos) in [("a", "left"), ("b", "right")] {
                writeln!(
                    out,
                    r#"        %{side}Row = arith.select %{side}SingleOuter, %lo, %outer : index
        %{side}Col = arith.select %{side}SingleInner, %lo, %inner : index
        %{side}First = arith.muli %{side}Row, %{side}Inner : index
        %{pos} = arith.addi %{side}First, %{side}Col : index"#
                )?;
            }
        } else if self.batched() {
            out.push_str(
                r#"        %left = arith.select %aSingleCount, %lo, %batch : index
        %right = arith.select %bSingleCount, %lo, %batch : index
"#,
            );
        } else {
            out.push_str("        %left = arith.constant 0 : index\n        %right = arith.constant 0 : index\n");
        }
        out.push_str(
            r#"        %base0 = arith.muli %left, %len0 : index
        %base1 = arith.muli %right, %len1 : index
        %base2 = arith.muli %batch, %len2 : index
"#,
        );
        out.push_str(
            r#"      scf.for %r = %lo to %m step %step {
        %cr = arith.muli %r, %n : index
        scf.for %j = %lo to %n step %step {
          %product = scf.for %p = %lo to %k step %step iter_args(%acc = %zero_f) -> (f32) {
"#,
        );
        for (var, transposed, row, width, col, height) in [
            ("a", self.left_transposed, "r", "k", "p", "m"),
            ("b", self.right_transposed, "p", "n", "j", "k"),
        ] {
            let (outer, stride, inner) = if transposed {
                (col, height, row)
            } else {
                (row, width, col)
            };
            writeln!(
                out,
                "            %{var}r = arith.muli %{outer}, %{stride} : index\n            %{var} = arith.addi %{var}r, %{inner} : index"
            )?;
        }
        for (arg, var) in ["a", "b"].into_iter().enumerate() {
            let suffix = if self.reduced() { "_raw" } else { "" };
            writeln!(
                out,
                "            %index{arg} = arith.addi %base{arg}, %{var} : index\n            %v{var}{suffix} = memref.load %arg{arg}[%index{arg}] : memref<?x{element}>"
            )?;
            if self.reduced() {
                writeln!(
                    out,
                    "            %v{var} = arith.extf %v{var}_raw : {element} to f32"
                )?;
            }
        }
        out.push_str(
            r#"            %mul = arith.mulf %va, %vb : f32
            %next = arith.addf %acc, %mul : f32
            scf.yield %next : f32
          }
          %c = arith.addi %cr, %j : index
"#,
        );
        let result = if self.reduced() {
            writeln!(
                out,
                "          %rounded = arith.truncf %product : f32 to {element}"
            )?;
            "%rounded"
        } else {
            "%product"
        };
        writeln!(
            out,
            "          %index2 = arith.addi %base2, %c : index\n          memref.store {result}, %arg2[%index2] : memref<?x{element}>"
        )?;
        out.push_str("        }\n      }\n      }\n    }\n");
        Ok(())
    }
}
