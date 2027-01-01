
// A single AIV visits one logical warp or block at a time. The compiler completes
// all argument evaluations before entering these functions. No participant
// re-executes a load, a side effect or the prefix of its kernel.
namespace csxx_aiv {
template<class T> using Array = T __ubuf__*;
template<class T> __aicore__ inline Array<T> field(__ubuf__ uint8_t* address) {
    return reinterpret_cast<Array<T>>(address);
}
__aicore__ inline int width(int count, int lane) {
    const int remaining = count - (lane & ~31);
    return remaining < 32 ? remaining : 32;
}
template<class T>
__aicore__ inline void vote(int count, Array<T> input, Array<int32_t> output, int mode) {
    int total = 0;
    for (int i = 0; i < count; ++i) total += (input[i] != 0);
    const int result = mode == 0 ? total : mode == 1 ? total == count : total != 0;
    for (int i = 0; i < count; ++i) output[i] = result;
}
__aicore__ inline GpuLane at(const GpuLane& origin, int index) {
    GpuLane lane = origin;
    lane.threadIdx.x = index % lane.blockDim.x;
    index /= lane.blockDim.x;
    lane.threadIdx.y = index % lane.blockDim.y;
    index /= lane.blockDim.y;
    lane.threadIdx.z = index % lane.blockDim.z;
    index /= lane.blockDim.z;
    // Ordinary sweeps cover just the origin block. For a packed grid,
    // origin is block zero and the lane array spans all logical blocks.
    if (index) {
        lane.blockIdx.x = index % lane.gridDim.x;
        index /= lane.gridDim.x;
        lane.blockIdx.y = index % lane.gridDim.y;
        lane.blockIdx.z = index / lane.gridDim.y;
    }
    return lane;
}

__aicore__ inline uint32_t active(int count) {
    // count is always in [1, 32], including for a one-lane tail.
    return 0xffffffffu >> (32 - count);
}

template<class T>
__aicore__ inline auto bits(T value) {
    if constexpr (sizeof(T) == 4) return __builtin_bit_cast(uint32_t, value);
    else return __builtin_bit_cast(uint64_t, value);
}

enum Mode { ballot_sync, all_sync, any_sync, match_any_sync, match_all_sync,
            reduce_add_sync, reduce_min_sync, reduce_max_sync,
            reduce_and_sync, reduce_or_sync, reduce_xor_sync };

template<Mode mode, class T, class R>
__aicore__ inline void collect(int count, Array<uint32_t> masks, Array<T> input, Array<R> output) {
    uint32_t pending = active(count);
    for (int i = 0; i < count; ++i) {
        const uint32_t own = 1u << i;
        if (!(pending & own)) continue;
        // CUDA requires all named, non-exited lanes to supply the same
        // mask and to include themselves. Bound all accesses even for
        // unspecified inputs. Process each disjoint cohort just once.
        const uint32_t group = (masks[i] & pending) | own;
        uint32_t members = group;
        uint32_t selected = 0;
        R result = R(0);
        if constexpr (mode >= reduce_add_sync) {
            result = input[i];
            for (int j = i + 1; j < count; ++j) {
                if (!(group & (1u << j))) continue;
                R v = input[j];
                if constexpr (mode == reduce_add_sync)
                    result = __builtin_bit_cast(R, uint32_t(result) + uint32_t(v));
                if constexpr (mode == reduce_min_sync) result = v < result ? v : result;
                if constexpr (mode == reduce_max_sync) result = v > result ? v : result;
                if constexpr (mode == reduce_and_sync) result &= v;
                if constexpr (mode == reduce_or_sync) result |= v;
                if constexpr (mode == reduce_xor_sync) result ^= v;
            }
        } else {
            for (int j = i; j < count; ++j) {
                if (!(group & (1u << j))) continue;
                if constexpr (mode == match_any_sync || mode == match_all_sync) {
                    if (bits(input[i]) == bits(input[j])) selected |= 1u << j;
                } else if (input[j]) selected |= 1u << j;
            }
            if constexpr (mode == match_any_sync) members = selected;
            if constexpr (mode == match_all_sync) result = selected == group ? group : 0u;
            else if constexpr (mode == all_sync) result = selected == group;
            else if constexpr (mode == any_sync) result = selected != 0;
            else result = selected;
        }
        for (int j = i; j < count; ++j)
            if (members & (1u << j)) output[j] = result;
        pending &= ~members;
    }
}

template<class T>
__aicore__ inline T shuffle(Array<T> input, uint32_t mask, uint32_t lane, uint32_t selector,
                           uint32_t width, int mode, int count) {
    input += lane & ~31u;
    count = csxx_aiv::width(count, lane);
    lane &= 31u;
    if (!width || width > 32 || (width & (width - 1))) return input[lane];
    const uint32_t offset = lane & (width - 1);
    const uint32_t base = lane - offset;
    uint32_t src = lane;
    if (mode == 0) src = base + (selector & (width - 1));
    if (mode == 1 && selector <= offset) src -= selector;
    if (mode == 2 && selector < width - offset) src += selector;
    if (mode == 3 && (lane ^ selector) < base + width) src ^= selector;
    if (src >= uint32_t(count) || !(mask & (1u << src))) src = lane;
    return input[src];
}
} // namespace csxx_aiv
