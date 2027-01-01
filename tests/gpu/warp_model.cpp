// Exercise both shuffle-based lowerings with actual concurrent threads.
// The model validates operand selection and participation, not vendor ABI.
#include "cpu.hpp"
#include <cassert>
#include <cstring>

namespace ascend {
#define __aicore__
#define __global__
inline uint32_t asc_activemask() { return __activemask(); }
inline uint32_t asc_ballot(int p) { return __ballot_sync(0xffffffffu, p); }
inline void asc_syncthreads() { __syncthreads(); }
template<class T> T asc_shfl(T x, int lane, int width) {
    return __shfl_sync(0xffffffffu, x, lane, width);
}
inline uint32_t asc_reduce_add(uint32_t x) { return ::csxx_warp_reduce_add_sync(0xffffffffu, x); }
template<class T> T asc_reduce_min(T x) { return ::csxx_warp_reduce_min_sync(0xffffffffu, x); }
template<class T> T asc_reduce_max(T x) { return ::csxx_warp_reduce_max_sync(0xffffffffu, x); }
#include "ascend_warp.hpp"
#include "warp_device.hpp"
#include "groups.hpp"
#undef __global__
#undef __aicore__
}

namespace legacy {
#define CSXX_NV_WARP 1
#define __device__
#define __forceinline__ inline
inline int __ffs(int x) { return __builtin_ffs(x); }
inline uint32_t __float_as_uint(float x) {
    uint32_t bits;
    std::memcpy(&bits, &x, sizeof(bits));
    return bits;
}
inline int64_t __double_as_longlong(double x) {
    int64_t bits;
    std::memcpy(&bits, &x, sizeof(bits));
    return bits;
}
#include "warp_device.hpp"
#undef __forceinline__
#undef __device__
}

static void check(int n, bool sparse) {
    int status = gpu_launch(dim3(), dim3(n), true, [=] {
        const int id = threadIdx.x & 31;
        const uint32_t active = __activemask();
        // Some singleton groups and some groups that include lane 31.
        const uint32_t selected = n & 1 ? 0x80000001u : 0xaaaaaaaau;
        const uint32_t mask = sparse ? active & ((selected & (1u << id)) ? selected : ~selected) : active;
        const uint32_t payload = 0x7fc00000u | (id % 3);
        float key;
        std::memcpy(&key, &payload, sizeof(key));
        uint32_t group = 0, sum = 0, xored = 0;
        int lo = 32, hi = -32;
        for (int i = 0; i < 32; ++i) {
            if (!(mask & (1u << i))) continue;
            if (i % 3 == id % 3) group |= 1u << i;
            sum += 0x7fffffffu - i;
            xored ^= uint32_t(i * 37);
            if (i - 16 < lo) lo = i - 16;
            if (i - 16 > hi) hi = i - 16;
        }
        int pred = -1;
        const int32_t v = 0x7fffffff - id;
        const uint32_t expected_all = group == mask ? mask : 0u;
#define CHECK(ns) do { \
    assert(ns::csxx_warp_match_any_sync(mask, key) == group); \
    assert(ns::csxx_warp_match_all_sync(mask, key, &pred) == expected_all); \
    assert(pred == (group == mask)); \
    assert(ns::csxx_warp_match_any_sync(mask, 9ull + (uint64_t(id % 3) << 48)) == group); \
    assert(uint32_t(ns::csxx_warp_reduce_add_sync(mask, v)) == sum); \
    assert(ns::csxx_warp_reduce_min_sync(mask, id - 16) == lo); \
    assert(ns::csxx_warp_reduce_max_sync(mask, id - 16) == hi); \
    assert(ns::csxx_warp_reduce_and_sync(mask, ~(1u << id)) == ~mask); \
    assert(ns::csxx_warp_reduce_or_sync(mask, 1u << id) == mask); \
    assert(ns::csxx_warp_reduce_xor_sync(mask, uint32_t(id * 37)) == xored); \
} while (0)
        CHECK();
        if (!sparse) CHECK(ascend);
        CHECK(legacy);
#undef CHECK
        assert(legacy::csxx_warp_match_any_sync(mask, double(id % 3)) == group);
    });
    assert(status == 0);
}

int main() {
    for (auto block : {dim3(37), dim3(8, 4, 2)}) {
        int out[64] = {};
        assert(gpu_launch(dim3(), block, true, [&] { ascend::gpu_Groups(out); }) == 0);
        for (int i = 0; i < block.x * block.y * block.z; ++i) assert(out[i] == 1);
    }
    for (int n : {1, 5, 17, 31, 32, 37, 63}) {
        check(n, false);
        check(n, true);
    }
}
