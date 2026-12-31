// CPU oracle for the register interface of mma.m16n8k16.row.col.
// Decode the full 16x16 A and 16x8 B by inverse register lookup. All CTA
// lanes run concurrently in the same model used by the row tests.
struct Fragment {
    uint32_t a[4], b[2];
};
template <bool BF16>
static float unpack(uint32_t pair, int k) {
    const uint16_t bits = uint16_t(pair >> (16 * (k & 1)));
    return BF16 ? csxx_bf16_f32(bits) : csxx_f16_f32(bits);
}

template <bool BF16>
static void mma_model(float& x0, float& x1, float& x2, float& x3,
                      uint32_t a0, uint32_t a1, uint32_t a2, uint32_t a3,
                      uint32_t b0, uint32_t b1) {
    static Fragment warps[8][32];
    const int id = int(threadIdx.y * blockDim.x + threadIdx.x);
    const int lane = id % 32;
    Fragment* tile = warps[id / 32];
    tile[lane] = {{a0, a1, a2, a3}, {b0, b1}};
    __syncthreads();
    float* accum[] = {&x0, &x1, &x2, &x3};
    for (int index = 0; index < 4; ++index) {
        const int row = (lane / 4) + (index / 2) * 8;
        const int col = (lane % 4) * 2 + index % 2;
        for (int k = 0; k < 16; ++k) {
            const int pair = (k % 8) / 2;
            const uint32_t a = tile[(row % 8) * 4 + pair].a[2 * (k / 8) + row / 8];
            const uint32_t b = tile[col * 4 + pair].b[k / 8];
            *accum[index] += unpack<BF16>(a, k) * unpack<BF16>(b, k);
        }
    }
    __syncthreads();
}
