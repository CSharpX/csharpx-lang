// Validate the CSharpX scalar path against a higher-precision host oracle.
// Adjacent inputs on each side of negative poles must retain their signs.
#include <cassert>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <limits>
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
#include "gamma_scalar.hpp"

static float oracle(float x, bool logabs) {
    if (std::isnan(x)) return x;
    if (logabs) {
        if (x==1.f || x==2.f) return 0.f;
        if (std::isinf(x) || (x<=0.f && std::trunc(x)==x)) return INFINITY;
        return float(std::lgamma(double(x)));
    }
    if (x==0.f) return std::copysign(INFINITY,x);
    if (x<0.f && std::trunc(x)==x) return NAN;
    if (x<-48.f) return (int(-x)&1) ? 0.f : -0.f;
    return float(std::tgamma(double(x)));
}

int main() {
    std::vector<float> x;
    auto around=[&](float a) {
        float lo=a, hi=a;
        x.push_back(a);
        for(int i=0;i<16;++i) {
            x.push_back(lo=std::nextafter(lo,-INFINITY));
            x.push_back(hi=std::nextafter(hi,INFINITY));
        }
    };
    for(int n=-256;n<=256;++n) around(n/4.f);
    for (float a : {0.f, -0.f, 0x1p-126f, -0x1p-126f, 1.f, 2.f,
                    -2.4570247f, -2.7476826f, -3.1435809f, -3.9552943f,
                    35.0401f, -0x1p22f, -0x1p23f, 0x1p121f, INFINITY, -INFINITY, NAN})
        around(a);
    std::mt19937 rng(4917);
    for(int i=0;i<50000;++i) {
        x.push_back(__builtin_bit_cast(float,uint32_t(rng())));
        x.push_back(std::uniform_real_distribution<float>(-49.f,37.f)(rng));
    }
    const int n=int(x.size());
    std::vector<float> y(2*n+2,12345.f);
    serial_GammaScalar(x.data(),y.data()+1,n,(n+126)/127,1,1,127,1,1);
    assert(y.front()==12345.f && y.back()==12345.f);
    int64_t worst[2]={};
    for(int i=0;i<n;++i) for(int op=0;op<2;++op) {
        float got=y[1+2*i+op], ref=oracle(x[i],op==1);
        if(std::isnan(got) && std::isnan(ref)) continue;
        uint32_t actual=__builtin_bit_cast(uint32_t,got), expected=__builtin_bit_cast(uint32_t,ref);
        if (actual==expected) continue;
        int64_t ulps=std::abs(int64_t(actual)-int64_t(expected));
        if(ulps<=1 && std::isfinite(ref) && std::isfinite(got) && ref!=0 && got!=0 &&
           std::signbit(ref)==std::signbit(got)) {
            worst[op]=1;
            continue;
        }
        std::fprintf(stderr,"op=%d x=%a ref=%a got=%a error=%lld ulp\n",
                     op,x[i],ref,got,(long long)ulps);
        return 1;
    }
    std::printf("%d Gamma inputs passed, maximum error %d and %d ulp\n", n,int(worst[0]),int(worst[1]));
}
