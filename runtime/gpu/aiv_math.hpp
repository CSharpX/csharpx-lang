// A2/A3 scalar fallback. A single TPipe belongs to the serial grid, not to
// each logical lane. The two aligned UB slots never overlap. Wait for the
// prior scalar read before the next use, including calls nested in helpers.
template<int Op>
__aicore__ inline float csxx_aiv_unary(float x, const GpuLane& lane) {
    auto input = lane.math->Get<float>();
    auto output = input[8];
    input.SetValue(0, x);
    AscendC::PipeBarrier<PIPE_ALL>();
    if constexpr (Op == 0) AscendC::Exp(output, input, 1);
    if constexpr (Op == 1) AscendC::Ln(output, input, 1);
    if constexpr (Op == 2) AscendC::Sqrt(output, input, 1);
    if constexpr (Op == 3) AscendC::Erf(output, input, lane.advanced->Get<uint8_t>(), 1);
    if constexpr (Op == 4) AscendC::Erfc(output, input, lane.advanced->Get<uint8_t>(), 1);
    if constexpr (Op == 5) AscendC::Tanh(output, input, lane.advanced->Get<uint8_t>(), 1);
    if constexpr (Op == 6) AscendC::Sin(output, input, lane.advanced->Get<uint8_t>(), 1);
    if constexpr (Op == 7) AscendC::Cos(output, input, lane.advanced->Get<uint8_t>(), 1);
    AscendC::PipeBarrier<PIPE_ALL>();
    float result = output.GetValue(0);
    AscendC::PipeBarrier<PIPE_ALL>();
    return result;
}
__aicore__ inline float csxx_aiv_expf(float x, const GpuLane& lane) {
    if ((csxx_aiv_bits(x) & 0x7fffffffu) >= 0x7f800000u) return x < 0.0f ? 0.0f : x;
    return csxx_aiv_unary<0>(x, lane);
}
__aicore__ inline float csxx_aiv_logf(float x, const GpuLane& lane) {
    if (x == 0.0f) return csxx_aiv_float(0xff800000u);
    if (x < 0.0f) return csxx_aiv_float(0x7fc00000u);
    if (csxx_aiv_bits(x) >= 0x7f800000u) return x;
    return csxx_aiv_unary<1>(x, lane);
}
__aicore__ inline float csxx_aiv_sqrtf(float x, const GpuLane& lane) {
    if (x == 0.0f) return x;
    if (x < 0.0f) return csxx_aiv_float(0x7fc00000u);
    if (csxx_aiv_bits(x) >= 0x7f800000u) return x;
    return csxx_aiv_unary<2>(x, lane);
}
__aicore__ inline float csxx_aiv_rsqrtf(float x, const GpuLane& lane) {
    if (x == 0.0f) return csxx_aiv_copysignf(csxx_aiv_float(0x7f800000u), x, lane);
    return 1.0f / csxx_aiv_sqrtf(x, lane);
}
__aicore__ inline float csxx_aiv_log1pf(float x, const GpuLane& lane) {
    const float y = 1.0f + x;
    if (y == 1.0f) return x;
    const float log = csxx_aiv_logf(y, lane);
    if (y <= 0.0f || csxx_aiv_bits(y) >= 0x7f800000u) return log;
    return log - ((y - 1.0f) - x) / y;
}
__aicore__ inline float csxx_aiv_expm1f(float x, const GpuLane& lane) {
    if (x == 0.0f) return x;
    if (csxx_aiv_fabsf(x, lane) > 0.5f) return csxx_aiv_expf(x, lane) - 1.0f;
    float term = x, total = x;
    for (int k = 2; k <= 10; ++k) {
        term *= x / float(k);
        total += term;
    }
    return total;
}
__aicore__ inline float csxx_aiv_log2f(float x, const GpuLane& lane) {
    return csxx_aiv_logf(x, lane) * 1.4426950408889634f;
}
__aicore__ inline float csxx_aiv_log10f(float x, const GpuLane& lane) {
    return csxx_aiv_logf(x, lane) * 0.4342944819032518f;
}
__aicore__ inline float csxx_aiv_hypotf(float x, float y, const GpuLane& lane) {
    float a = csxx_aiv_fabsf(x, lane);
    float b = csxx_aiv_fabsf(y, lane);
    if (csxx_aiv_bits(a) == 0x7f800000u || csxx_aiv_bits(b) == 0x7f800000u) return csxx_aiv_float(0x7f800000u);
    if (a != a || b != b) return a + b;
    if (a < b) { float t = a; a = b; b = t; }
    if (b == 0.0f) return a;
    const float r = b / a;
    return a * csxx_aiv_sqrtf(1.0f + r * r, lane);
}
__aicore__ inline float csxx_aiv_erff(float x, const GpuLane& lane) {
    return csxx_aiv_unary<3>(x, lane);
}
__aicore__ inline float csxx_aiv_erfcf(float x, const GpuLane& lane) {
    return csxx_aiv_unary<4>(x, lane);
}
__aicore__ inline float csxx_aiv_tanhf(float x, const GpuLane& lane) {
    return csxx_aiv_unary<5>(x, lane);
}
__aicore__ inline float csxx_aiv_sinf(float x, const GpuLane& lane) {
    return csxx_aiv_unary<6>(x, lane);
}
__aicore__ inline float csxx_aiv_cosf(float x, const GpuLane& lane) {
    return csxx_aiv_unary<7>(x, lane);
}

// Nonzero finite base and exponent. Reduce ln(x) near 1 with
// z=(m-1)/(m+1). Retain the low term until after multiplying by y:
// a single rounded log can lose many ulps when x is close to one.
namespace csxx_pow {
// The residual below measures a *rounded* product. Do not let a later
// subtraction contract into the original multiplication and account for
// the same rounding error twice. Keep the barrier local to these products.
__aicore__ inline float rounded(float a, float b) {
    volatile float value = a*b;
    return value;
}
// Split into two 12-bit significands. Each partial product is exact in FP32.
__aicore__ inline float residual(float a, float b, float product) {
    float ah = csxx_aiv_float(csxx_aiv_bits(a) & 0xfffff000u);
    float bh = csxx_aiv_float(csxx_aiv_bits(b) & 0xfffff000u);
    float al = a - ah, bl = b - bh;
    return (((ah * bh - product) + ah * bl) + al * bh) + al * bl;
}

__aicore__ inline uint32_t magnitude(uint32_t bits, float y, const GpuLane& lane) {
    const float ln2_hi = 0.693145751953125f, ln2_lo = 1.4286068203094172e-6f;
    int e;
    float m = csxx_aiv_normalize(bits,e);
    if (m > 1.4142135623730951f) { m *= 0.5f; ++e; }
    const float d = m + 1.0f, num = m - 1.0f, z = num / d;
    const float product = rounded(z,d), u = z * z;
    const float correction = ((num - product - residual(z,d,product)) - z * (m - (d-1.0f))) / d;
    const float series = 1.f/3.f + u*(1.f/5.f + u*(1.f/7.f + u*(1.f/9.f + u*(1.f/11.f + u/13.f))));
    const float lead = float(e)*ln2_hi;
    const float h = lead + 2.0f*z;
    const float l = ((lead-h) + 2.0f*z) + float(e)*ln2_lo
                  + 2.0f*(z*u*series + correction/(1.0f-u));
    const float log_hi = h + l, log_lo = (h-log_hi) + l;
    const float p = rounded(y,log_hi);
    if (p > 90.0f) return 0x7f800000u;
    if (p < -105.0f) return 0;
    const float tail = residual(y,log_hi,p) + y*log_lo;
    const float k = csxx_aiv_round(p * 1.4426950408889634f, true);
    const float r = (p-k*ln2_hi) + (tail-k*ln2_lo);
    return csxx_aiv_scale(csxx_aiv_expf(r,lane), int(k));
}
} // namespace csxx_pow

__aicore__ inline float csxx_aiv_powf(float x, float y, const GpuLane& lane) {
    const uint32_t raw = csxx_aiv_bits(x), ax = raw & 0x7fffffffu;
    const uint32_t ay = csxx_aiv_bits(y) & 0x7fffffffu;
    const uint32_t inf = 0x7f800000u, one = 0x3f800000u, nan = 0x7fc00000u;
    if (ay == 0 || raw == one) return 1.0f;
    if (ax > inf || ay > inf) return csxx_aiv_float(nan);
    if (ay == inf) {
        if (ax == one) return 1.0f;
        return csxx_aiv_float(((ax > one) == (y > 0.0f)) ? inf : 0u);
    }
    // At and above 2^24 every representable integer is even.
    bool integer = ay >= 0x4b800000u || csxx_aiv_bits(csxx_aiv_directed(y,0)) == csxx_aiv_bits(y);
    bool odd = integer && ay < 0x4b800000u && (int(y) & 1) != 0;
    uint32_t sign = odd ? raw & 0x80000000u : 0u;
    if (ax == 0 || ax == inf)
        return csxx_aiv_float(sign | (((ax == inf) == (y > 0.0f)) ? inf : 0u));
    if (raw != ax && !integer) return csxx_aiv_float(nan);
    if (ax == one) return csxx_aiv_float(sign | one);
    if (y == 1.0f) return x;
    if (y == -1.0f) return 1.0f/x;
    if (y == 2.0f) return x*x;
    if (y == 0.5f) return csxx_aiv_sqrtf(x,lane);
    return csxx_aiv_float(sign | csxx_pow::magnitude(ax,y,lane));
}

__aicore__ inline float csxx_aiv_exp2f(float x, const GpuLane& lane) {
    if (x != x) return x;
    if (x >= 128.0f) return csxx_aiv_float(0x7f800000u);
    if (x <= -150.0f) return 0.f;
    float k = csxx_aiv_round(x,true);
    float normalized = csxx_aiv_expf((x-k)*0.6931471805599453f,lane);
    return csxx_aiv_float(csxx_aiv_scale(normalized,int(k)));
}
__aicore__ inline float csxx_aiv_tanf(float x, const GpuLane& lane) {
    if (x == 0.0f) return x;
    if ((csxx_aiv_bits(x) & 0x7fffffffu) >= 0x7f800000u) return x-x;
    const float s = csxx_aiv_sinf(x,lane);
    return s/csxx_aiv_cosf(x,lane);
}
__aicore__ inline float csxx_aiv_asinf(float x, const GpuLane& lane) {
    float root = csxx_aiv_sqrtf((1.0f-x)*(1.0f+x),lane);
    return csxx_aiv_atan2f(x,root,lane);
}
__aicore__ inline float csxx_aiv_acosf(float x, const GpuLane& lane) {
    float root = csxx_aiv_sqrtf((1.0f-x)*(1.0f+x),lane);
    return csxx_aiv_atan2f(root,x,lane);
}

__aicore__ inline float csxx_aiv_hyperbolic(float a, bool odd, const GpuLane& lane) {
    if (a > 90.f) return csxx_aiv_float(0x7f800000u);
    if (a > 88.f) {
        // exp(a) could overflow even though the final result still fits.
        float e = csxx_aiv_expf(0.5f*a,lane);
        return (0.5f*e)*e;
    }
    if (odd && a < 0.5f) {
        if (a < 0.000244140625f) return a;
        float t = csxx_aiv_expm1f(a,lane);
        return 0.5f*(t + t/(t+1.0f));
    }
    float e = csxx_aiv_expf(a,lane);
    return 0.5f*(e + (odd ? -1.0f : 1.0f)/e);
}
__aicore__ inline float csxx_aiv_sinhf(float x, const GpuLane& lane) {
    float value = csxx_aiv_hyperbolic(csxx_aiv_fabsf(x,lane),true,lane);
    return csxx_aiv_copysignf(value,x,lane);
}
__aicore__ inline float csxx_aiv_coshf(float x, const GpuLane& lane) {
    return csxx_aiv_hyperbolic(csxx_aiv_fabsf(x,lane),false,lane);
}

// Use log1p on the near branch. Above 4096 the correction to log(2*x)
// is below one FP32 ulp, and squaring x risks intermediate overflow.
__aicore__ inline float csxx_aiv_asinhf(float x, const GpuLane& lane) {
    float a = csxx_aiv_fabsf(x,lane);
    if (a < 0.000244140625f) return x;
    float t;
    if (a >= 4096.f) t = csxx_aiv_logf(a,lane) + 0.6931471805599453f;
    else {
        float u = a*a;
        t = csxx_aiv_log1pf(a + u/(1.f+csxx_aiv_sqrtf(u+1.f,lane)),lane);
    }
    return csxx_aiv_copysignf(t,x,lane);
}
__aicore__ inline float csxx_aiv_acoshf(float x, const GpuLane& lane) {
    if (x < 1.f) return csxx_aiv_float(0x7fc00000u);
    if (x >= 4096.f) return csxx_aiv_logf(x,lane) + 0.6931471805599453f;
    float d = x-1.f;
    return csxx_aiv_log1pf(d + csxx_aiv_sqrtf(d*(x+1.f),lane),lane);
}
__aicore__ inline float csxx_aiv_atanhf(float x, const GpuLane& lane) {
    float a = csxx_aiv_fabsf(x,lane);
    if (a > 1.f) return csxx_aiv_float(0x7fc00000u);
    if (a == 1.f) return csxx_aiv_copysignf(csxx_aiv_float(0x7f800000u),x,lane);
    if (a < 0.000244140625f) return x;
    float t = csxx_aiv_log1pf((2.f*a)/(1.f-a),lane);
    return csxx_aiv_copysignf(0.5f*t,x,lane);
}
