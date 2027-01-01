// Execute the compiler's real expressions for SIMT, AIV and the native
// reference executor. The host checks binary64 bits, including signed zero.
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <limits>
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
#endif
#endif
#include "soft_double.hpp"

template<class T, class V> static T bits(V v) { return __builtin_bit_cast(T, v); }

template<class T> static uint64_t integer(double x) {
    using limits = std::numeric_limits<T>;
    if (std::isnan(x)) return 0;
    if (x <= double(limits::min())) return uint64_t(limits::min());
    if (x >= double(limits::max())) return uint64_t(limits::max());
    return uint64_t(T(x));
}

// Independent binary16 oracle. Scale by an exact power of two and let
// nearbyint round at the target binade's spacing, including subnormals.
static uint16_t half_bits(double x) {
    const uint16_t sign = std::signbit(x) ? 0x8000 : 0;
    const double a = std::fabs(x);
    if (std::isnan(x)) return sign | 0x7e00;
    if (a >= 65520.0) return sign | 0x7c00;
    if (a < 0x1p-14) return sign | uint16_t(std::nearbyint(a * 0x1p24));
    int e;
    const auto m = std::frexp(a, &e);
    return sign | uint16_t(1024 * (e+13) + std::nearbyint(m * 2048));
}

static void check(uint64_t x, uint64_t y) {
    const double a = bits<double>(x), b = bits<double>(y);
    const auto f = bits<float>(uint32_t(x));
    uint64_t out[26] = {};
#ifdef HOST_EXECUTOR
    double value = a;
    gpu_SoftDouble(&value, b, out);
#elif defined(MODEL_AIV)
    auto value = x;
    gpu_SoftDouble(&value, y, out, GpuLane{});
#else
    auto value = x;
    gpu_SoftDouble(&value, y, out);
#endif
    unsigned k = 0;
    auto exact = [&](uint64_t expected) {
        if (out[k] != expected) {
            std::fprintf(stderr, "op=%u x=%a y=%a got=%llx expected=%llx\n",
                k, a, b, (unsigned long long)out[k], (unsigned long long)expected);
            std::abort();
        }
        ++k;
    };
    auto fp = [&](double expected) {
        // Arithmetic can quiet or canonicalize a NaN. Bit operations below
        // must preserve every bit, including a signaling NaN's payload.
        if (std::isnan(expected) && std::isnan(bits<double>(out[k]))) ++k;
        else exact(bits<uint64_t>(expected));
    };
    fp(a+b);
    fp(a-b);
    fp(a*b);
    fp(a/b);
    fp(std::fmod(a,b));
    exact((a==b) | ((a!=b)<<1) | ((a<b)<<2) | ((a<=b)<<3) | ((a>b)<<4) | ((a>=b)<<5));
    if (std::isnan(a) && std::isnan(bits<float>(uint32_t(out[k])))) ++k;
    else exact(bits<uint32_t>(float(a)));
    if (std::isnan(a) && (out[k]&0x7fffu)>0x7c00u) ++k;
    else exact(half_bits(a));
    exact(integer<int64_t>(a));
    exact(integer<uint64_t>(a));
    exact(integer<int32_t>(a));
    exact(integer<uint32_t>(a));
    exact(uint8_t(integer<int32_t>(a)));
    exact(x ^ (1ull<<63));
    exact(x);
    fp(double(int64_t(x)));
    fp(double(x));
    fp(double(f));
    exact(x);
    fp(a*b);
    fp(a*b+1.0);
    fp(a+(a+1.0));
    fp((a+1.0)-1.0);
    fp(a+16777217.0);
    fp(a+3.0);
    fp(double(f));
    if (k != sizeof(out)/sizeof(out[0])) std::abort();
}

int main() {
    using U = uint64_t;
    std::vector<U> edge;
    for (double v : {0., 0x1p-1074, 0x1p-1022, 0x1p-150, 0x1p-126, 0x1p-25,
                     0x1p-14, 0.5, 1., 1.+0x1p-11, 1.+0x1p-24, 2., 65520.,
                     0x1p31, 0x1p32, 0x1p53, 0x1p63, 0x1p64, 0x1p128, 0x1p1023,
                     std::numeric_limits<double>::infinity()}) {
        for (U raw : {bits<U>(v)-1, bits<U>(v), bits<U>(v)+1}) {
            edge.push_back(raw);
            edge.push_back(raw | (U(1)<<63));
        }
    }
    for (U x : edge) for (U y : edge) check(x,y);
    std::mt19937_64 rng(4242);
    for (int j=0; j<100000; ++j) {
        const U x=rng(), y=rng();
        check(x,y);
        check(x & ((U(1)<<53)-1),y);
        check(x,(x^(U(1)<<63)) + y%2049 - 1024);
    }
    std::printf("%zu binary64 pairs passed\n", edge.size()*edge.size()+300000);
}
