// AIV scalar helpers need no TPipe or UB scratch.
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

// Binary long division with 24-bit significands. The nonzero residual
// is exact, even if x/y would overflow or a subnormal would flush.
// Only the last quotient bit is needed to break a half-way tie.
__aicore__ inline float csxx_aiv_mod(float x, float y, bool nearest) {
    uint32_t sign = csxx_aiv_bits(x) & 0x80000000u;
    uint32_t a = csxx_aiv_bits(x) & 0x7fffffffu;
    uint32_t b = csxx_aiv_bits(y) & 0x7fffffffu;
    if (!b || a >= 0x7f800000u || b > 0x7f800000u) return csxx_aiv_float(0x7fc00000u);
    if (!a || b == 0x7f800000u || (!nearest && a < b)) return x;
    int ea = int(a >> 23), eb = int(b >> 23);
    if (ea) a = 0x800000u | (a & 0x7fffffu);
    else {
        ea = 1;
        while (a < 0x800000u) { a <<= 1; --ea; }
    }
    if (eb) b = 0x800000u | (b & 0x7fffffu);
    else {
        eb = 1;
        while (b < 0x800000u) { b <<= 1; --eb; }
    }
    if (ea < eb) {
        if (!nearest || ea+1 != eb || a <= b) return x;
        a = (b << 1)-a;
        sign ^= 0x80000000u;
    } else {
        while (ea > eb) {
            if (a >= b) a -= b;
            if (!a) return csxx_aiv_float(sign);
            a <<= 1;
            --ea;
        }
        bool odd = a >= b;
        if (odd) a -= b;
        if (nearest && ((a << 1) > b || ((a << 1) == b && odd))) {
            a = b-a;
            sign ^= 0x80000000u;
        }
    }
    if (!a) return csxx_aiv_float(sign);
    while (a < 0x800000u) { a <<= 1; --ea; }
    if (ea > 0) return csxx_aiv_float(sign | (uint32_t(ea) << 23) | (a & 0x7fffffu));
    return csxx_aiv_float(sign | (a >> (1-ea)));
}
__aicore__ inline float csxx_aiv_fmodf(float x, float y, const GpuLane&) {
    return csxx_aiv_mod(x,y,false);
}
__aicore__ inline float csxx_aiv_remainderf(float x, float y, const GpuLane&) {
    return csxx_aiv_mod(x,y,true);
}
