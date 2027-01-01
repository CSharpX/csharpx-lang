// Run the generated AIV fallback with guarded scalar operands. Only the
// AscendC arithmetic primitives and the launch prologue are modeled here.
#include "ascend_vector.hpp"
#include <cstdio>
#include <limits>
#include <random>
#define __aicore__
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
#include "aiv_body.hpp"

int main() {
    const float small = std::numeric_limits<float>::denorm_min();
    std::vector<float> x, y;
    for (float a : {-INFINITY, INFINITY, NAN, -0.0f, 0.f, small, -small, 1.e-8f, -1.e-8f, -0.5f,
                    0.5f, 1.5f, 2.5f, -2.5f, 3.5f, -3.5f, 1.f, -1.f, -0.99999994f, 8388607.5f,
                    8388608.f, 1.e-30f, 1.e30f, 88.f, -90.f}) {
        for (float b : {-INFINITY, INFINITY, NAN, -0.f, 0.f, 1.f, -1.f, small, 1.e30f, 2.f, -2.f, 3.f, -3.f, 0.5f, 2.5f, 16777215.f, 16777216.f}) {
            x.push_back(a);
            y.push_back(b);
        }
    }
    std::mt19937 rng(261);
    for (int i = 0; i < 20000; ++i) {
        x.push_back((int(rng() % 1000001) - 500000) * (i % 2 ? 0.000001f : 0.0002f));
        y.push_back((int(rng() % 1000001) - 500000) * 0.0001f);
    }
    const int n = int(x.size());
    std::vector<float> dst(32 * n + 2, -723.f);
    serial_Math(x.data(), y.data(), dst.data() + 1, n, (n+62)/63, 1, 1, 63, 1, 1);
    assert(dst.front() == -723.f && dst.back() == -723.f);
    for (int i = 0; i < n; ++i) {
        float a = x[i], b = y[i];
        float low = std::fmin(a, b), high = std::fmax(a, b);
        if (a == 0 && b == 0) {
            low = (std::signbit(a) || std::signbit(b)) ? -0.f : 0.f;
            high = (std::signbit(a) && std::signbit(b)) ? -0.f : 0.f;
        }
        float expect[] = {std::fabs(a), std::copysign(a,b), low, high, std::fdim(a,b),
                          std::nextafter(a,b), std::round(a), std::rint(a), std::nearbyint(a),
                          std::exp(a), std::log(a), std::sqrt(a), 1.f/std::sqrt(a),
                          std::log1p(a), std::expm1(a), std::log2(a), std::log10(a), std::hypot(a,b),
                          std::erf(a), std::erfc(a), std::tanh(a), std::sin(a), std::cos(a),
                          std::floor(a), std::ceil(a), std::trunc(a),
                          std::log1p(std::expm1(a < -0.5f ? -0.5f : a)),
                          std::fmod(a,b), std::remainder(a,b), std::fmod(a,b), std::fmod(a,b), std::pow(a,b)};
        for (int j = 0; j < 32; ++j) {
            const float ref = expect[j], got = dst[i*32 + j + 1];
            if (std::isnan(ref) && std::isnan(got)) continue;
            if (ref == got && std::signbit(ref) == std::signbit(got)) continue;
            if (j == 31 && std::isfinite(got) && std::isfinite(ref) && ref != 0 && got != 0 &&
                std::signbit(got) == std::signbit(ref) &&
                std::abs(int64_t(csxx_aiv_bits(ref)) - int64_t(csxx_aiv_bits(got))) <= 5) continue;
            if (((j >= 9 && j <= 22) || j == 26) && std::isfinite(got) && std::isfinite(ref) &&
                ref != 0 && std::abs(ref-got) <= 1.e-6f * std::abs(ref)) continue;
            std::fprintf(stderr, "row %d op %d x=%a y=%a ref=%a got=%a\n", i, j, a, b, ref, got);
            return 1;
        }
    }
    // With contraction enabled, a fused subtraction once counted the
    // low product twice. Exercise very large exponents near |x| == 1,
    // small exponents on arbitrary bit patterns and the full FP32 range.
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    tmp.values.resize(16);
    GpuLane lane = {};
    lane.math = &tmp;
    std::mt19937 powers(287);
    for (int i=0; i<2400000; ++i) {
        float a = csxx_aiv_float(powers()), b = csxx_aiv_float(powers());
        if (i%4 == 0) {
            a = csxx_aiv_float(0x3f800000u + powers()%65537 - 32768);
            b = float(int(powers()%3900001)-2150000)*0.00005f/std::log(a);
        } else if (i%4 == 1) {
            a = std::fabs(a);
            b = float(int(powers()%2000001)-1000000)*0.000001f;
        } else if (i%4 == 2) {
            a = std::fabs(a);
            b = float(int(powers()%3900001)-2150000)*0.00005f/std::log(a);
        }
        float ref=std::pow(a,b), got=csxx_aiv_powf(a,b,lane);
        if (std::isnan(ref) && std::isnan(got)) continue;
        if (csxx_aiv_bits(ref) == csxx_aiv_bits(got)) continue;
        const int64_t distance = std::abs(int64_t(csxx_aiv_bits(ref)) - int64_t(csxx_aiv_bits(got)));
        if (std::isfinite(got) && std::isfinite(ref) && ref != 0 && got != 0 &&
            std::signbit(got) == std::signbit(ref) && distance <= 5) continue;
        std::fprintf(stderr, "powf(%a, %a) ref=%a got=%a\n", a, b, ref, got);
        return 1;
    }
    // Exercise the entire exponent range, signed zeros and halfway ties
    // without evaluating unrelated transcendental functions on raw bits.
    for (int i=0;i<200000;i++) {
        float a=csxx_aiv_float(rng()), b=csxx_aiv_float(rng());
        if (i<256) { a=float(i-128)+.5f; b=(i%2)? -1.f:1.f; }
        for (bool nearest : {false,true}) {
            float expected=nearest?std::remainder(a,b):std::fmod(a,b);
            float got=csxx_aiv_mod(a,b,nearest);
            assert((std::isnan(expected) && std::isnan(got)) ||
                   csxx_aiv_bits(expected)==csxx_aiv_bits(got));
        }
    }
}
