// A2/A3 scalar fallback. A single TPipe belongs to the serial grid, not to
// each logical lane. The two aligned UB slots never overlap. Wait for the
// prior scalar read before the next use, including calls nested in helpers.
__aicore__ inline uint32_t csxx_aiv_bits(float x) {
    return __builtin_bit_cast(uint32_t, x);
}
__aicore__ inline float csxx_aiv_float(uint32_t x) {
    return __builtin_bit_cast(float, x);
}
__aicore__ inline float csxx_aiv_fabsf(float x, const GpuLane&) {
    return csxx_aiv_float(csxx_aiv_bits(x) & 0x7fffffffu);
}
__aicore__ inline float csxx_aiv_copysignf(float x, float y, const GpuLane&) {
    return csxx_aiv_float((csxx_aiv_bits(x) & 0x7fffffffu) | (csxx_aiv_bits(y) & 0x80000000u));
}
__aicore__ inline float csxx_aiv_fminf(float x, float y, const GpuLane&) {
    if (x == y) return csxx_aiv_float(csxx_aiv_bits(x) | csxx_aiv_bits(y));
    return x < y || y != y ? x : y;
}
__aicore__ inline float csxx_aiv_fmaxf(float x, float y, const GpuLane&) {
    if (x == y) return csxx_aiv_float(csxx_aiv_bits(x) & csxx_aiv_bits(y));
    return x > y || y != y ? x : y;
}
__aicore__ inline float csxx_aiv_fdimf(float x, float y, const GpuLane&) {
    return x <= y ? 0.0f : x - y;
}
__aicore__ inline float csxx_aiv_nextafterf(float x, float y, const GpuLane& lane) {
    if (x != x || y != y) return x + y;
    if (x == y) return y;
    if (x == 0.0f) return csxx_aiv_copysignf(csxx_aiv_float(1u), y, lane);
    uint32_t bits = csxx_aiv_bits(x);
    return csxx_aiv_float((x < y) == (x > 0.0f) ? bits + 1u : bits - 1u);
}
__aicore__ inline float csxx_aiv_round(float x, bool even) {
    uint32_t raw = csxx_aiv_bits(x);
    uint32_t sign = raw & 0x80000000u;
    uint32_t mag = raw & 0x7fffffffu;
    if (mag >= 0x4b000000u) return x;
    if (mag < 0x3f800000u) {
        bool up = mag > 0x3f000000u || (!even && mag == 0x3f000000u);
        return csxx_aiv_float(sign | (up ? 0x3f800000u : 0u));
    }
    uint32_t unit = 1u << (150u - (mag >> 23));
    uint32_t tail = mag & (unit - 1u);
    mag -= tail;
    if (tail > unit / 2 || (tail == unit / 2 && (!even || (mag & unit)))) mag += unit;
    return csxx_aiv_float(mag | sign);
}
__aicore__ inline float csxx_aiv_roundf(float x, const GpuLane&) { return csxx_aiv_round(x, false); }
__aicore__ inline float csxx_aiv_rintf(float x, const GpuLane&) { return csxx_aiv_round(x, true); }
__aicore__ inline float csxx_aiv_nearbyintf(float x, const GpuLane&) { return csxx_aiv_round(x, true); }

// The scalar AIV path has no dependency on the host rounding mode. Cut
// fractional bits directly so tiny signed inputs still round outwards.
__aicore__ inline float csxx_aiv_directed(float x, int direction) {
    uint32_t raw = csxx_aiv_bits(x), mag = raw & 0x7fffffffu;
    if (!mag || mag >= 0x4b000000u) return x;
    uint32_t sign = raw & 0x80000000u;
    bool away = sign ? direction < 0 : direction > 0;
    if (mag < 0x3f800000u) return csxx_aiv_float(sign | (away ? 0x3f800000u : 0u));
    uint32_t unit = 1u << (150u - (mag >> 23));
    uint32_t tail = mag & (unit - 1u);
    return csxx_aiv_float(raw - tail + (away && tail ? unit : 0u));
}
__aicore__ inline float csxx_aiv_floorf(float x, const GpuLane&) { return csxx_aiv_directed(x, -1); }
__aicore__ inline float csxx_aiv_ceilf(float x, const GpuLane&) { return csxx_aiv_directed(x, 1); }
__aicore__ inline float csxx_aiv_truncf(float x, const GpuLane&) { return csxx_aiv_directed(x, 0); }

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
