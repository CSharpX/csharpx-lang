
// A block owns one word of UB. The last barrier also protects consecutive
// votes and helper calls from a fast lane resetting a still-live count.
__aicore__ inline int32_t csxx_block_vote(int32_t predicate, __ubuf__ int32_t* votes, int mode) {
    if (threadIdx.x == 0 && threadIdx.y == 0 && threadIdx.z == 0) *votes = 0;
    asc_syncthreads();
    if (predicate != 0) asc_atomic_add(votes, 1);
    asc_syncthreads();
    int32_t total = *votes;
    asc_syncthreads();
    if (mode == 1) return total == int32_t(blockDim.x * blockDim.y * blockDim.z);
    if (mode == 2) return total != 0;
    return total;
}
