// Test the actual emitted scalar expressions with a host execution model.
// Use independent wide arithmetic and byte indexing as the reference.
#include <cassert>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <random>
#include <vector>

#ifndef HOST_EXECUTOR
#define __global__
#define __aicore__
#define __vector__
#define __gm__
#ifdef MODEL_AIV
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
#else
struct ThreadCoord { int x = 0; } blockIdx, blockDim, threadIdx;
#endif
#endif
#include "integer_generated.hpp"

static uint32_t find(uint32_t mask, uint32_t base, int off) {
    if (!off) return (mask >> base) & 1u ? base : UINT32_MAX;
    int n = 0;
    for (int i = 0; i < 32; ++i) {
        int bit = off > 0 ? i : 31 - i;
        if (off > 0 ? bit < int(base) : bit > int(base)) continue;
        if ((mask >> bit) & 1u) ++n;
        if (n == std::abs(off)) return uint32_t(bit);
    }
    return UINT32_MAX;
}

static uint64_t reverse(uint64_t x, int width) {
    uint64_t result = 0;
    for (int i = 0; i < width; ++i) result = (result << 1) | ((x >> i) & 1);
    return result;
}

static int64_t part(uint32_t x, int width, int i, bool sign) {
    const int64_t mod = 1LL << width;
    const int64_t v = (x >> (i * width)) & (mod - 1);
    return sign && v >= mod / 2 ? v - mod : v;
}

static uint32_t dot(uint32_t x, uint32_t y, uint32_t c, bool sign, int mode) {
    int64_t sum = c;
    int n = mode == 2 ? 4 : 2;
    for (int j = 0; j < n; ++j)
        sum += part(x, 32 / n, j, sign) * part(y, 8, mode == 1 ? j+2 : j, sign);
    return uint32_t(sum);
}

int main() {
    constexpr int n = 65537, block = 63, grid = (n + block - 1) / block;
    constexpr uint64_t guard = 0x3fe18a725e84bb17ULL;
    std::vector<uint64_t> left(n), right(n), result(n*34+2, guard);
    std::vector<uint32_t> extra(n);
    uint64_t cases[] = {0,1,2,31,32,33,63,64,UINT32_MAX,UINT64_MAX,
        0x0000000100000000ULL,0x7fffffffffffffffULL,0x8000000000000000ULL,
        0x80000000,0x7fffffff,0x800000,0x7fffff,0x807fff00,0x7fc01357,
        0xff800000,0x7f800000,0x7f800001,0x7ff800000000ab35ULL,0xfff0000000000000ULL};
    int size = int(sizeof(cases) / sizeof(cases[0]));
    std::mt19937_64 generator(173);
    for (int i = 0; i < n; ++i) {
        left[i] = i < size*size ? cases[i / size] : generator();
        right[i] = i < size*size ? cases[i % size] : generator();
        extra[i] = i < size*size ? uint32_t(cases[(i*5)%size]) : uint32_t(generator());
    }
    uint64_t* out = result.data()+1;
#ifdef HOST_EXECUTOR
    assert(gpu_launch_IntegerOps(grid,1,1,block,1,1,nullptr,left.data(),right.data(),extra.data(),out,n) == 0);
    std::vector<int64_t> input(cases, cases+size), output(size);
    assert(gpu_launch_DoubleBits(1,1,1,size,1,1,nullptr,input.data(),output.data()) == 0);
    assert(input == output);
#elif defined(MODEL_AIV)
    serial_IntegerOps(left.data(),right.data(),extra.data(),out,n,grid,1,1,block,1,1);
#else
    blockDim.x = block;
    for (blockIdx.x = 0; blockIdx.x < grid; ++blockIdx.x)
        for (threadIdx.x = 0; threadIdx.x < block; ++threadIdx.x)
            gpu_IntegerOps(left.data(),right.data(),extra.data(),out,n);
#endif
    assert(result.front() == guard && result.back() == guard);
    for (int i = 0; i < n; ++i) {
        uint64_t a = left[i], b = right[i];
        uint32_t x = uint32_t(a), y = uint32_t(b), c = extra[i];
        int64_t p = int32_t(x), q = int32_t(y);
        uint64_t u = uint64_t(x) + y;
        uint64_t pair = x | (uint64_t(y) << 32);
        uint32_t perm = 0;
        for (int j = 0; j < 4; ++j)
            perm |= uint32_t((pair >> (8*((c >> (j*4))%8))) % 256) << (8*j);
        int s = c % 32, t = c > 32 ? 32 : int(c);
        uint64_t ref[] = {
            reverse(x,32), reverse(a,64),
            uint32_t(x ? __builtin_clz(x) : 32), uint32_t(__builtin_ffs(int32_t(x))),
            uint32_t(a ? __builtin_clzll(a) : 64), uint32_t(__builtin_ffsll(int64_t(a))),
            uint32_t(__builtin_popcount(x)), uint32_t(__builtin_popcountll(a)), perm,
            find(x,y%32,int(c%67)-33), (pair << s) >> 32, (pair << t) >> 32,
            uint32_t(pair >> s), uint32_t(pair >> t),
            uint32_t((p+q) >> 1), uint32_t((p+q+1) >> 1),
            uint32_t(part(x,24,0,true)*part(y,24,0,true)), uint32_t((p*q)>>32),
            u/2, (u+1)/2, uint32_t(part(x,24,0,false)*part(y,24,0,false)),
            (uint64_t(x)*y)>>32, uint64_t((__int128(int64_t(a))*int64_t(b))>>64),
            uint64_t((__uint128_t(a)*b)>>64),
            uint32_t(std::abs(p-q)+c), uint32_t(std::abs(int64_t(x)-y)+c),
            dot(x,y,c,true,0), dot(x,y,c,true,1), dot(x,y,c,true,2),
            dot(x,y,c,false,0), dot(x,y,c,false,1), dot(x,y,c,false,2), x, y
        };
        static_assert(sizeof(ref)/sizeof(*ref) == 34);
        for (int j = 0; j < 34; ++j) {
            if (out[i*34+j] != ref[j]) {
                std::fprintf(stderr,"sample %d, op %d, got %llx expected %llx\n",
                             i,j,(unsigned long long)out[i*34+j],(unsigned long long)ref[j]);
                return 1;
            }
        }
    }
    puts("integer intrinsics passed");
}
