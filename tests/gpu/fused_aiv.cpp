// Compare the emitted CSharpX implementation against single-rounding
// arithmetic. Test both Clang contraction modes on every build.
#include <cassert>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <random>
#include <vector>

#define __global__
#define __aicore__
#define __vector__
#define __gm__
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
#include "fused_aiv.hpp"

int main() {
    constexpr uint32_t edge[] = {
        0, 1, 2, 3, 0x003fffff, 0x00400000, 0x007fffff, 0x00800000,
        0x00800001, 0x33800000, 0x33800001, 0x3effffff, 0x3f000000,
        0x3f7ffffe, 0x3f7fffff, 0x3f800000, 0x3f800001, 0x3fc00000,
        0x40000000, 0x4b7fffff, 0x5f800000, 0x7f7ffffe, 0x7f7fffff,
        0x7f800000, 0x7f800001, 0x7fc01234
    };
    std::vector<float> x,y,z;
    auto add = [&](uint32_t a, uint32_t b, uint32_t c) {
        x.push_back(csxx_i_uint_as_float(a));
        y.push_back(csxx_i_uint_as_float(b));
        z.push_back(csxx_i_uint_as_float(c));
    };
    for (auto a : edge) for (auto b : edge) for (auto c : edge)
        for (unsigned sign=0;sign<8;sign++)
            add(a|((sign&1)<<31),b|((sign&2)<<30),c|((sign&4)<<29));
    std::mt19937 rng(0x5e1ec7);
    for (int i=0;i<250000;i++) {
        uint32_t a=rng(), b=rng(), c=rng();
        add(a,b,c);
        // Cancellation after a rounded product must expose its low bits.
        float rounded=csxx_i_uint_as_float(a)*csxx_i_uint_as_float(b);
        add(a,b,csxx_i_float_as_uint(-rounded));
    }
    int n=int(x.size());
    std::vector<float> result(n+2,-99);
    serial_Fused(x.data(),y.data(),z.data(),result.data()+1,n,(n+126)/127,1,1,127,1,1);
    assert(result.front()==-99 && result.back()==-99);
    for (int i=0;i<n;i++) {
        float ref=std::fma(x[i],y[i],z[i]);
        float got=result[i+1];
        if (std::isnan(got) && std::isnan(ref)) continue;
        if (csxx_i_float_as_uint(got)==csxx_i_float_as_uint(ref)) continue;
        std::fprintf(stderr,"i=%d fma(%a,%a,%a): got %a, expected %a\n",i,x[i],y[i],z[i],got,ref);
        return 1;
    }
    std::printf("%d fused multiply-add cases passed\n",n);
}
