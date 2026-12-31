// FP16/BF16 have uint16_t storage at the host/device boundary. Convert only
// when requested by the typed expression. All rounding is nearest, ties even.
#if defined(CSXX_NV_REDUCED)
#include <cuda_fp16.h>
CSXX_FP_INLINE uint32_t csxx_float_bits(float value) { return __float_as_uint(value); }
CSXX_FP_INLINE float csxx_bits_float(uint32_t bits) { return __uint_as_float(bits); }
CSXX_FP_INLINE uint16_t csxx_f32_f16(float value) {
    return __half_as_ushort(__float2half_rn(value));
}
CSXX_FP_INLINE float csxx_f16_f32(uint16_t bits) {
    return __half2float(__ushort_as_half(bits));
}
#else
CSXX_FP_INLINE uint32_t csxx_float_bits(float value) { return __builtin_bit_cast(uint32_t, value); }
CSXX_FP_INLINE float csxx_bits_float(uint32_t bits) { return __builtin_bit_cast(float, bits); }
CSXX_FP_INLINE uint16_t csxx_f32_f16(float value) {
    const uint32_t bits = csxx_float_bits(value);
    const uint32_t sign = (bits >> 16) & 0x8000u;
    const uint32_t magnitude = bits & 0x7fffffffu;
    const uint32_t exponent = magnitude >> 23;
    if (magnitude > 0x7f800000u)
        return uint16_t(sign | 0x7e00u | ((bits >> 13) & 0x3ffu));
    if (exponent >= 143) return uint16_t(sign | 0x7c00u);
    if (exponent < 102) return uint16_t(sign);
    if (exponent < 113) {
        // Subnormal result. Shift the implicit one into the fraction too.
        const uint32_t significand = (bits & 0x7fffffu) | 0x800000u;
        const uint32_t shift = 126 - exponent;
        const uint32_t bias = (1u << (shift - 1)) - 1u + ((significand >> shift) & 1u);
        return uint16_t(sign | ((significand + bias) >> shift));
    }
    const uint32_t bias = 0xfffu + ((bits >> 13) & 1u);
    return uint16_t(sign | (((magnitude + bias) >> 13) - (112u << 10)));
}

CSXX_FP_INLINE float csxx_f16_f32(uint16_t bits) {
    const uint32_t sign = uint32_t(bits & 0x8000u) << 16;
    uint32_t fraction = bits & 0x3ffu;
    uint32_t exponent = (bits >> 10) & 31u;
    if (!exponent) {
        if (!fraction) return csxx_bits_float(sign);
        exponent = 113;
        while (!(fraction & 0x400u)) { fraction <<= 1; --exponent; }
        fraction &= 0x3ffu;
    } else if (exponent == 31) {
        exponent = 255;
        if (fraction) fraction |= 0x200u;
    } else {
        exponent += 112;
    }
    return csxx_bits_float(sign | (exponent << 23) | (fraction << 13));
}
#endif

CSXX_FP_INLINE uint16_t csxx_f32_bf16(float value) {
    const uint32_t bits = csxx_float_bits(value);
    if ((bits & 0x7fffffffu) > 0x7f800000u) return uint16_t((bits >> 16) | 0x40u);
    return uint16_t((bits + 0x7fffu + ((bits >> 16) & 1u)) >> 16);
}
CSXX_FP_INLINE float csxx_bf16_f32(uint16_t bits) {
    return csxx_bits_float(uint32_t(bits) << 16);
}
CSXX_FP_INLINE uint16_t csxx_u16_bits(uint16_t bits) { return bits; }
#undef CSXX_FP_INLINE
#undef CSXX_NV_REDUCED
