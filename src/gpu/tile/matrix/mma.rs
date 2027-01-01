//! PTX ISA, "Matrix Fragments for mma.m16n8k16 with floating point type".
//! Eight warps cover a 32x32 output. Stage a zero-padded K tile so every
//! warp always executes the full instruction, including at matrix edges.
use super::{MatrixPlan, OUTPUT, Result, SIDE, Serialize, Write};

const PITCH: usize = SIDE + 2; // 9 words per row. Avoid a 16-word bank stride on B.

#[derive(Serialize)]
pub(super) struct Layout {
    minimum_sm: u16,
    warp_tile_mnk: [usize; 3],
    warps_mn: [usize; 2],
    shared_pitch_elements: usize,
    shared_bytes: usize,
}

pub(super) fn layout() -> Layout {
    Layout {
        minimum_sm: 80,
        warp_tile_mnk: [16, 8, 16],
        warps_mn: [2, 4],
        shared_pitch_elements: PITCH,
        shared_bytes: 2 * OUTPUT * PITCH * 2,
    }
}

impl MatrixPlan {
    pub(super) fn mma(&self, out: &mut String) -> Result<()> {
        let kind = self.dtype.ir();
        let (am, ak, a) = self.left_indices();
        let (bk, bn, source) = self.right_indices();
        let [c0, c1, c2, c3] = ["d0", "d1", "d2", "d3"].map(|v| self.dtype.store(v));
        // The flattened CTA lane is not the lane id inside a warp.
        // p / 4 (mod 8) picks one row of A and one column of B. p % 4
        // picks a consecutive pair in the K direction of both operands.
        writeln!(
            out,
            r#"    constexpr int S = {SIDE}, T = {OUTPUT}, P = {PITCH};
    __shared__ uint16_t lhs[T * P];
    __shared__ uint16_t rhs[T * P];
    const int tid = threadIdx.y * S + threadIdx.x;
    const int warp = tid / 32, group = (tid % 32) / 4, pair = 2 * (tid % 4);
    const int m0 = 16 * (warp / 4) + group, n0 = 8 * (warp % 4);
    const int ai = m0 * P + pair, bi = (n0 + group) * P + pair;
    const int across = (n - 1) / T + 1, tiles = ((m - 1) / T + 1) * across;
    for (int64_t tile = blockIdx.x; tile < tiles; tile += gridDim.x) {{
        const int64_t r = (tile / across) * T, col = (tile % across) * T;
        float d0 = 0, d1 = 0, d2 = 0, d3 = 0;
        for (int64_t p = 0; p < k; p += S) {{
            for (int q = tid; q < T * S; q += S * S) {{
                const int64_t ar = r + {am}, ac = p + {ak};
                const int64_t br = p + {bk}, bc = col + {bn};
                lhs[({am}) * P + {ak}] = ar < m && ac < k ? {a} : 0;
                rhs[({bn}) * P + {bk}] = br < k && bc < n ? {source} : 0;
            }}
            __syncthreads();"#
        )?;
        // Pack in register order explicitly so neither the base alignment
        // of GM nor reinterpreting a short[] as int[] can affect correctness.
        for (reg, array, offset) in [
            ("a0", "lhs", "ai"),
            ("a1", "lhs", "ai + 8 * P"),
            ("a2", "lhs", "ai + 8"),
            ("a3", "lhs", "ai + 8 * P + 8"),
            ("b0", "rhs", "bi"),
            ("b1", "rhs", "bi + 8"),
        ] {
            writeln!(
                out,
                "            const uint32_t {reg} = uint32_t({array}[{offset}]) | (uint32_t({array}[{offset} + 1]) << 16);"
            )?;
        }
        writeln!(
            out,
            r#"            asm volatile("mma.sync.aligned.m16n8k16.row.col.f32.{kind}.{kind}.f32 "
                         "{{%0,%1,%2,%3}}, {{%4,%5,%6,%7}}, {{%8,%9}}, {{%0,%1,%2,%3}};"
                         : "+f"(d0), "+f"(d1), "+f"(d2), "+f"(d3)
                         : "r"(a0), "r"(a1), "r"(a2), "r"(a3), "r"(b0), "r"(b1));
            __syncthreads();
        }}
        const int64_t i = r + m0, j = col + n0 + pair;
        if (i < m && j < n) c[i * n + j] = {c0};
        if (i < m && j + 1 < n) c[i * n + j + 1] = {c1};
        if (i + 8 < m && j < n) c[(i + 8) * n + j] = {c2};
        if (i + 8 < m && j + 1 < n) c[(i + 8) * n + j + 1] = {c3};
    }}"#
        )?;
        Ok(())
    }
}
