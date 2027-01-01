
// CANN exchanges with an absolute source lane. Compute CUDA subgroup
// boundaries explicitly, then execute one converged width-32 exchange.
__aicore__ inline int32_t csxx_warp_source(uint32_t selector, uint32_t width, int mode) {
    const uint32_t lane = (threadIdx.x + blockDim.x * (threadIdx.y + blockDim.y * threadIdx.z)) & 31u;
    const uint32_t offset = lane & (width - 1u);
    const uint32_t base = lane - offset;
    if (mode == 0) return base + (selector & (width - 1u));
    if (mode == 1 && selector <= offset) return lane - selector;
    if (mode == 2 && selector < width - offset) return lane + selector;
    if (mode == 3 && (lane ^ selector) < base + width) return lane ^ selector;
    return lane;
}
template<class T>
__aicore__ inline T csxx_warp_shuffle(uint32_t, T value, uint32_t selector, int32_t width, int mode) {
    return asc_shfl(value, csxx_warp_source(selector, width, mode), 32);
}
__aicore__ inline uint32_t csxx_warp_ballot(uint32_t mask, int32_t predicate) {
    return asc_ballot(predicate) & mask;
}
__aicore__ inline int32_t csxx_warp_any(uint32_t mask, int32_t predicate) {
    return (asc_ballot(predicate) & mask) != 0;
}
__aicore__ inline int32_t csxx_warp_all(uint32_t mask, int32_t predicate) {
    return (asc_ballot(predicate) & mask) == (asc_activemask() & mask);
}
// Only used for full masks in block-uniform control flow.
__aicore__ inline void csxx_warp_sync(uint32_t = 0xffffffffu) {
    asc_syncthreads();
}
