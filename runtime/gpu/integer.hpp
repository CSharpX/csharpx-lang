// Portable scalar operations. All intentional wraparound happens at an
// unsigned width. The CUDA target uses compiler intrinsics except for dots.
CSXX_INT_INLINE int32_t csxx_i_signed(uint32_t bits) {
#ifdef CSXX_INT_NV
    return int32_t(bits);
#else
    return __builtin_bit_cast(int32_t, bits);
#endif
}

#ifndef CSXX_INT_NV
CSXX_INT_INLINE uint32_t csxx_i_brev(uint32_t x) {
    x = ((x & 0x55555555u) << 1) | ((x >> 1) & 0x55555555u);
    x = ((x & 0x33333333u) << 2) | ((x >> 2) & 0x33333333u);
    x = ((x & 0x0f0f0f0fu) << 4) | ((x >> 4) & 0x0f0f0f0fu);
    x = ((x & 0x00ff00ffu) << 8) | ((x >> 8) & 0x00ff00ffu);
    return (x << 16) | (x >> 16);
}

CSXX_INT_INLINE uint64_t csxx_i_brevll(uint64_t x) {
    return (uint64_t(csxx_i_brev(uint32_t(x))) << 32) | csxx_i_brev(uint32_t(x >> 32));
}

CSXX_INT_INLINE int32_t csxx_i_popc(uint32_t x) {
    x -= (x >> 1) & 0x55555555u;
    x = (x & 0x33333333u) + ((x >> 2) & 0x33333333u);
    return int32_t((((x + (x >> 4)) & 0x0f0f0f0fu) * 0x01010101u) >> 24);
}
CSXX_INT_INLINE int32_t csxx_i_popcll(uint64_t x) {
    return csxx_i_popc(uint32_t(x)) + csxx_i_popc(uint32_t(x >> 32));
}
CSXX_INT_INLINE int32_t csxx_i_clz(int32_t x) {
    uint32_t bits = uint32_t(x);
    bits |= bits >> 1;
    bits |= bits >> 2;
    bits |= bits >> 4;
    bits |= bits >> 8;
    bits |= bits >> 16;
    return 32 - csxx_i_popc(bits);
}
CSXX_INT_INLINE int32_t csxx_i_clzll(int64_t x) {
    const uint32_t hi = uint32_t(uint64_t(x) >> 32);
    return hi ? csxx_i_clz(csxx_i_signed(hi)) : 32 + csxx_i_clz(csxx_i_signed(uint32_t(x)));
}
CSXX_INT_INLINE int32_t csxx_i_ffs(int32_t x) {
    return x ? 1 + csxx_i_popc((uint32_t(x) - 1u) & ~uint32_t(x)) : 0;
}
CSXX_INT_INLINE int32_t csxx_i_ffsll(int64_t x) {
    return x ? 1 + csxx_i_popcll((uint64_t(x) - 1u) & ~uint64_t(x)) : 0;
}
CSXX_INT_INLINE uint32_t csxx_i_fns(uint32_t mask, uint32_t base, int32_t offset) {
    if (base >= 32u || offset < -32 || offset > 32) return 0xffffffffu;
    if (!offset) return (mask & (1u << base)) ? base : 0xffffffffu;
    const int32_t step = offset > 0 ? 1 : -1;
    for (int32_t i = int32_t(base); uint32_t(i) < 32u; i += step) {
        if (mask & (1u << i)) {
            offset -= step;
            if (!offset) return uint32_t(i);
        }
    }
    return 0xffffffffu;
}
CSXX_INT_INLINE uint32_t csxx_i_byte_perm(uint32_t x, uint32_t y, uint32_t s) {
    const uint64_t pair = uint64_t(x) | (uint64_t(y) << 32);
    uint32_t value = 0;
    for (int i = 0; i < 4; ++i) {
        const uint32_t index = (s >> (4 * i)) & 7u;
        value |= ((uint32_t(pair >> (8u * index)) & 255u) << (8 * i));
    }
    return value;
}

CSXX_INT_INLINE uint32_t csxx_i_funnelshift_lc(uint32_t lo, uint32_t hi, uint32_t shift) {
    return shift == 0 ? hi : shift >= 32 ? lo : (hi << shift) | (lo >> (32u - shift));
}
CSXX_INT_INLINE uint32_t csxx_i_funnelshift_rc(uint32_t lo, uint32_t hi, uint32_t shift) {
    return shift == 0 ? lo : shift >= 32 ? hi : (lo >> shift) | (hi << (32u - shift));
}
CSXX_INT_INLINE uint32_t csxx_i_funnelshift_l(uint32_t lo, uint32_t hi, uint32_t shift) {
    return csxx_i_funnelshift_lc(lo, hi, shift & 31u);
}
CSXX_INT_INLINE uint32_t csxx_i_funnelshift_r(uint32_t lo, uint32_t hi, uint32_t shift) {
    return csxx_i_funnelshift_rc(lo, hi, shift & 31u);
}

CSXX_INT_INLINE uint32_t csxx_i_uhadd(uint32_t x, uint32_t y) {
    return (x & y) + ((x ^ y) >> 1);
}
CSXX_INT_INLINE uint32_t csxx_i_urhadd(uint32_t x, uint32_t y) {
    return (x | y) - ((x ^ y) >> 1);
}
CSXX_INT_INLINE int32_t csxx_i_hadd(int32_t x, int32_t y) {
    return csxx_i_signed(csxx_i_uhadd(uint32_t(x) ^ 0x80000000u, uint32_t(y) ^ 0x80000000u) ^ 0x80000000u);
}
CSXX_INT_INLINE int32_t csxx_i_rhadd(int32_t x, int32_t y) {
    return csxx_i_signed(csxx_i_urhadd(uint32_t(x) ^ 0x80000000u, uint32_t(y) ^ 0x80000000u) ^ 0x80000000u);
}

CSXX_INT_INLINE uint32_t csxx_i_usad(uint32_t x, uint32_t y, uint32_t z) {
    return z + (x >= y ? x - y : y - x);
}
CSXX_INT_INLINE uint32_t csxx_i_sad(int32_t x, int32_t y, uint32_t z) {
    return csxx_i_usad(uint32_t(x) ^ 0x80000000u, uint32_t(y) ^ 0x80000000u, z);
}
CSXX_INT_INLINE uint32_t csxx_i_umul24(uint32_t x, uint32_t y) {
    return (x & 0xffffffu) * (y & 0xffffffu);
}
CSXX_INT_INLINE int32_t csxx_i_mul24(int32_t x, int32_t y) {
    const uint32_t a = ((uint32_t(x) & 0xffffffu) ^ 0x800000u) - 0x800000u;
    const uint32_t b = ((uint32_t(y) & 0xffffffu) ^ 0x800000u) - 0x800000u;
    return csxx_i_signed(a * b);
}
CSXX_INT_INLINE uint32_t csxx_i_umulhi(uint32_t x, uint32_t y) {
    return uint32_t((uint64_t(x) * y) >> 32);
}
CSXX_INT_INLINE int32_t csxx_i_mulhi(int32_t x, int32_t y) {
    return csxx_i_signed(uint32_t(uint64_t(int64_t(x) * int64_t(y)) >> 32));
}
CSXX_INT_INLINE uint64_t csxx_i_umul64hi(uint64_t x, uint64_t y) {
    // Add the cross-products separately. Their sum could require 65 bits.
    const uint64_t a = uint32_t(x), b = x >> 32, c = uint32_t(y), d = y >> 32;
    const uint64_t left = b * c + ((a * c) >> 32);
    const uint64_t right = a * d + uint32_t(left);
    return b * d + (left >> 32) + (right >> 32);
}
CSXX_INT_INLINE int64_t csxx_i_mul64hi(int64_t x, int64_t y) {
    uint64_t hi = csxx_i_umul64hi(uint64_t(x), uint64_t(y));
    if (x < 0) hi -= uint64_t(y);
    if (y < 0) hi -= uint64_t(x);
    return __builtin_bit_cast(int64_t, hi);
}

CSXX_INT_INLINE float csxx_i_int_as_float(int32_t x) { return __builtin_bit_cast(float, x); }
CSXX_INT_INLINE float csxx_i_uint_as_float(uint32_t x) { return __builtin_bit_cast(float, x); }
CSXX_INT_INLINE int32_t csxx_i_float_as_int(float x) { return __builtin_bit_cast(int32_t, x); }
CSXX_INT_INLINE uint32_t csxx_i_float_as_uint(float x) { return __builtin_bit_cast(uint32_t, x); }
#ifdef CSXX_INT_CPU
CSXX_INT_INLINE int64_t csxx_i_double_as_longlong(double x) { return __builtin_bit_cast(int64_t, x); }
CSXX_INT_INLINE double csxx_i_longlong_as_double(int64_t x) { return __builtin_bit_cast(double, x); }
CSXX_INT_INLINE int32_t csxx_i_double2loint(double x) {
    return csxx_i_signed(uint32_t(__builtin_bit_cast(uint64_t, x)));
}
CSXX_INT_INLINE int32_t csxx_i_double2hiint(double x) {
    return csxx_i_signed(uint32_t(__builtin_bit_cast(uint64_t, x) >> 32));
}
CSXX_INT_INLINE double csxx_i_hiloint2double(int32_t hi, int32_t lo) {
    const uint64_t bits = (uint64_t(uint32_t(hi)) << 32) | uint32_t(lo);
    return __builtin_bit_cast(double, bits);
}
#else
// Ascend device doubles already use the raw IEEE representation.
CSXX_INT_INLINE int64_t csxx_i_double_as_longlong(uint64_t x) { return __builtin_bit_cast(int64_t, x); }
CSXX_INT_INLINE uint64_t csxx_i_longlong_as_double(int64_t x) { return uint64_t(x); }
CSXX_INT_INLINE int32_t csxx_i_double2loint(uint64_t x) { return csxx_i_signed(uint32_t(x)); }
CSXX_INT_INLINE int32_t csxx_i_double2hiint(uint64_t x) { return csxx_i_signed(uint32_t(x >> 32)); }
CSXX_INT_INLINE uint64_t csxx_i_hiloint2double(int32_t hi, int32_t lo) {
    return (uint64_t(uint32_t(hi)) << 32) | uint32_t(lo);
}
#endif
#endif

// The signed arithmetic of the individual dot terms fits in int32.
// Accumulation wraps in uint32, preserving the initial accumulator bits.
CSXX_INT_INLINE int32_t csxx_i_byte(uint32_t x) { return int32_t((x & 255u) ^ 128u) - 128; }
CSXX_INT_INLINE int32_t csxx_i_short(uint32_t x) { return int32_t((x & 65535u) ^ 32768u) - 32768; }

CSXX_INT_INLINE int32_t csxx_i_dp4a_int(int32_t x, int32_t y, int32_t c) {
#if defined(CSXX_INT_NV) && defined(__CUDA_ARCH__) && __CUDA_ARCH__ >= 610
    int32_t value;
    asm("dp4a.s32.s32 %0, %1, %2, %3;" : "=r"(value) : "r"(x), "r"(y), "r"(c));
    return value;
#else
    uint32_t sum = uint32_t(c);
    for (int i = 0; i < 4; ++i) {
        const uint32_t a = uint32_t(x) >> (8 * i);
        const uint32_t b = uint32_t(y) >> (8 * i);
        sum += uint32_t(csxx_i_byte(a) * csxx_i_byte(b));
    }
    return csxx_i_signed(sum);
#endif
}

CSXX_INT_INLINE uint32_t csxx_i_dp4a_uint(uint32_t x, uint32_t y, uint32_t c) {
#if defined(CSXX_INT_NV) && defined(__CUDA_ARCH__) && __CUDA_ARCH__ >= 610
    uint32_t value;
    asm("dp4a.u32.u32 %0, %1, %2, %3;" : "=r"(value) : "r"(x), "r"(y), "r"(c));
    return value;
#else
    uint32_t sum = uint32_t(c);
    for (int i = 0; i < 4; ++i) {
        const uint32_t a = uint32_t(x) >> (8 * i);
        const uint32_t b = uint32_t(y) >> (8 * i);
        sum += (a & 255u) * (b & 255u);
    }
    return sum;
#endif
}

CSXX_INT_INLINE int32_t csxx_i_dp2a_lo_int(int32_t x, int32_t y, int32_t c) {
#if defined(CSXX_INT_NV) && defined(__CUDA_ARCH__) && __CUDA_ARCH__ >= 610
    int32_t value;
    asm("dp2a.lo.s32.s32 %0, %1, %2, %3;" : "=r"(value) : "r"(x), "r"(y), "r"(c));
    return value;
#else
    uint32_t sum = uint32_t(c);
    for (int i = 0; i < 2; ++i) {
        const uint32_t a = uint32_t(x) >> (16 * i);
        const uint32_t b = uint32_t(y) >> (8 * i);
        sum += uint32_t(csxx_i_short(a) * csxx_i_byte(b));
    }
    return csxx_i_signed(sum);
#endif
}

CSXX_INT_INLINE uint32_t csxx_i_dp2a_lo_uint(uint32_t x, uint32_t y, uint32_t c) {
#if defined(CSXX_INT_NV) && defined(__CUDA_ARCH__) && __CUDA_ARCH__ >= 610
    uint32_t value;
    asm("dp2a.lo.u32.u32 %0, %1, %2, %3;" : "=r"(value) : "r"(x), "r"(y), "r"(c));
    return value;
#else
    uint32_t sum = uint32_t(c);
    for (int i = 0; i < 2; ++i) {
        const uint32_t a = uint32_t(x) >> (16 * i);
        const uint32_t b = uint32_t(y) >> (8 * i);
        sum += (a & 65535u) * (b & 255u);
    }
    return sum;
#endif
}

CSXX_INT_INLINE int32_t csxx_i_dp2a_hi_int(int32_t x, int32_t y, int32_t c) {
#if defined(CSXX_INT_NV) && defined(__CUDA_ARCH__) && __CUDA_ARCH__ >= 610
    int32_t value;
    asm("dp2a.hi.s32.s32 %0, %1, %2, %3;" : "=r"(value) : "r"(x), "r"(y), "r"(c));
    return value;
#else
    uint32_t sum = uint32_t(c);
    for (int i = 0; i < 2; ++i) {
        const uint32_t a = uint32_t(x) >> (16 * i);
        const uint32_t b = uint32_t(y) >> (16 + 8 * i);
        sum += uint32_t(csxx_i_short(a) * csxx_i_byte(b));
    }
    return csxx_i_signed(sum);
#endif
}

CSXX_INT_INLINE uint32_t csxx_i_dp2a_hi_uint(uint32_t x, uint32_t y, uint32_t c) {
#if defined(CSXX_INT_NV) && defined(__CUDA_ARCH__) && __CUDA_ARCH__ >= 610
    uint32_t value;
    asm("dp2a.hi.u32.u32 %0, %1, %2, %3;" : "=r"(value) : "r"(x), "r"(y), "r"(c));
    return value;
#else
    uint32_t sum = uint32_t(c);
    for (int i = 0; i < 2; ++i) {
        const uint32_t a = uint32_t(x) >> (16 * i);
        const uint32_t b = uint32_t(y) >> (16 + 8 * i);
        sum += (a & 65535u) * (b & 255u);
    }
    return sum;
#endif
}

#undef CSXX_INT_INLINE
#undef CSXX_INT_NV
#undef CSXX_INT_CPU
