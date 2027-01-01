
// CSharpX SIMT warp match/reduce. The Ascend emitter has proved the
// participation mask is full or the converged current active mask.
#if defined(CSXX_NV_WARP)
#define CSXX_WARP_INLINE __device__ __forceinline__
#else
#define CSXX_WARP_INLINE __aicore__ inline
#endif

namespace csxx_warp_detail {
CSXX_WARP_INLINE uint32_t active(uint32_t mask) {
#if defined(CSXX_NV_WARP)
    // In a divergent warp, activemask() is not a substitute for rendezvous.
    return __ballot_sync(mask, 1);
#else
    return asc_activemask() & mask;
#endif
}
template<class T>
CSXX_WARP_INLINE T broadcast(uint32_t mask, T value, int32_t lane) {
#if defined(CSXX_NV_WARP)
    return __shfl_sync(mask, value, lane, 32);
#else
    return asc_shfl(value, lane, 32);
#endif
}

template<class T>
CSXX_WARP_INLINE auto bits(T x) {
    // A 64-bit C++ literal can have a different native type from int64_t.
    if constexpr (sizeof(T) == 4) return uint32_t(x);
    else return uint64_t(x);
}
#if defined(CSXX_NV_WARP)
CSXX_WARP_INLINE uint32_t bits(float x) { return __float_as_uint(x); }
CSXX_WARP_INLINE uint64_t bits(double x) { return uint64_t(__double_as_longlong(x)); }
#else
CSXX_WARP_INLINE uint32_t bits(float x) { return __builtin_bit_cast(uint32_t, x); }
#endif

CSXX_WARP_INLINE int first(uint32_t lanes) {
#if defined(CSXX_NV_WARP)
    return __ffs(int(lanes)) - 1;
#else
    return __builtin_ctz(lanes);
#endif
}

enum Op { Add, Min, Max, BitAnd, BitOr, BitXor };
template<Op op, class T>
CSXX_WARP_INLINE T combine(T a, T b) {
    if (op == Add) return T(uint32_t(a) + uint32_t(b));
    if (op == Min) return a < b ? a : b;
    if (op == Max) return a > b ? a : b;
    if (op == BitAnd) return a & b;
    if (op == BitOr) return a | b;
    return a ^ b;
}

template<Op op, class T>
CSXX_WARP_INLINE T fold(uint32_t mask, T value) {
    uint32_t lanes = active(mask);
    if (lanes == 0xffffffffu) {
        const int lane = (threadIdx.x + blockDim.x * (threadIdx.y + blockDim.y * threadIdx.z)) & 31;
        for (int delta = 16; delta; delta >>= 1) {
            T peer = broadcast(mask, value, lane ^ delta);
            value = combine<op>(value, peer);
        }
        return value;
    }
    // A partial warp must not shuffle from a missing source. Every
    // participant visits the same sequence of set bits, including lane 31.
    T result = broadcast(mask, value, first(lanes));
    for (lanes &= lanes - 1; lanes; lanes &= lanes - 1) {
        T peer = broadcast(mask, value, first(lanes));
        result = combine<op>(result, peer);
    }
    return result;
}
} // namespace csxx_warp_detail

template<class T>
CSXX_WARP_INLINE uint32_t csxx_warp_match_any_sync(uint32_t mask, T value) {
#if defined(CSXX_NV_WARP) && __CUDA_ARCH__ >= 700
    return __match_any_sync(mask, value);
#else
    using namespace csxx_warp_detail;
    auto key = bits(value);
    uint32_t equal = 0;
    for (uint32_t lanes = active(mask); lanes; lanes &= lanes - 1) {
        int src = first(lanes);
        auto peer = broadcast(mask, key, src);
        if (key == peer) equal |= 1u << src;
    }
    return equal;
#endif
}

template<class T>
CSXX_WARP_INLINE uint32_t csxx_warp_match_all_sync(uint32_t mask, T value, int32_t* pred) {
#if defined(CSXX_NV_WARP) && __CUDA_ARCH__ >= 700
    return __match_all_sync(mask, value, pred);
#else
    using namespace csxx_warp_detail;
    auto key = bits(value);
    uint32_t lanes = active(mask);
    auto head = broadcast(mask, key, first(lanes));
#if defined(CSXX_NV_WARP)
    int32_t same = __all_sync(mask, key == head);
#else
    int32_t same = (asc_ballot(key == head) & lanes) == lanes;
#endif
    *pred = same;
    return same ? lanes : 0;
#endif
}

template<class T>
CSXX_WARP_INLINE T csxx_warp_reduce_add_sync(uint32_t mask, T value) {
#if defined(CSXX_NV_WARP) && __CUDA_ARCH__ >= 800
    return T(__reduce_add_sync(mask, uint32_t(value)));
#elif !defined(CSXX_NV_WARP)
    return T(asc_reduce_add(uint32_t(value)));
#else
    return csxx_warp_detail::fold<csxx_warp_detail::Add>(mask, value);
#endif
}
template<class T>
CSXX_WARP_INLINE T csxx_warp_reduce_min_sync(uint32_t mask, T value) {
#if defined(CSXX_NV_WARP) && __CUDA_ARCH__ >= 800
    return __reduce_min_sync(mask, value);
#elif !defined(CSXX_NV_WARP)
    return asc_reduce_min(value);
#else
    return csxx_warp_detail::fold<csxx_warp_detail::Min>(mask, value);
#endif
}
template<class T>
CSXX_WARP_INLINE T csxx_warp_reduce_max_sync(uint32_t mask, T value) {
#if defined(CSXX_NV_WARP) && __CUDA_ARCH__ >= 800
    return __reduce_max_sync(mask, value);
#elif !defined(CSXX_NV_WARP)
    return asc_reduce_max(value);
#else
    return csxx_warp_detail::fold<csxx_warp_detail::Max>(mask, value);
#endif
}
CSXX_WARP_INLINE uint32_t csxx_warp_reduce_and_sync(uint32_t mask, uint32_t value) {
#if defined(CSXX_NV_WARP) && __CUDA_ARCH__ >= 800
    return __reduce_and_sync(mask, value);
#else
    return csxx_warp_detail::fold<csxx_warp_detail::BitAnd>(mask, value);
#endif
}
CSXX_WARP_INLINE uint32_t csxx_warp_reduce_or_sync(uint32_t mask, uint32_t value) {
#if defined(CSXX_NV_WARP) && __CUDA_ARCH__ >= 800
    return __reduce_or_sync(mask, value);
#else
    return csxx_warp_detail::fold<csxx_warp_detail::BitOr>(mask, value);
#endif
}
CSXX_WARP_INLINE uint32_t csxx_warp_reduce_xor_sync(uint32_t mask, uint32_t value) {
#if defined(CSXX_NV_WARP) && __CUDA_ARCH__ >= 800
    return __reduce_xor_sync(mask, value);
#else
    return csxx_warp_detail::fold<csxx_warp_detail::BitXor>(mask, value);
#endif
}
#undef CSXX_WARP_INLINE
#if defined(CSXX_NV_WARP)
#undef CSXX_NV_WARP
#endif
