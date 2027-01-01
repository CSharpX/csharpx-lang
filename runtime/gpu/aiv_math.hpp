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
