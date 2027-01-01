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

// Scale a positive normal result with explicit ties-to-even rounding
// into the subnormal range. An intermediate power of two can overflow.
__aicore__ inline uint32_t csxx_aiv_scale(float v, int n) {
    const uint32_t raw = csxx_aiv_bits(v);
    const int e = int(raw >> 23) + n;
    const uint32_t mantissa = raw & 0x7fffffu;
    if (e >= 255) return 0x7f800000u;
    if (e > 0) return (uint32_t(e) << 23) | mantissa;
    if (e < -23) return 0;
    const uint32_t shift = 1 - e, sig = 0x800000u | mantissa;
    return (sig + ((1u << (shift - 1)) - 1u) + ((sig >> shift) & 1u)) >> shift;
}

// Extract m and e such that |x| = m 2^e and 1 <= m < 2. Normalizing
// through bits keeps the subnormal path independent of flush-to-zero.
__aicore__ inline float csxx_aiv_normalize(uint32_t bits, int& e) {
    e = int(bits >> 23) - 127;
    if (e == -127) {
        ++e;
        while (!(bits & 0x800000u)) { bits <<= 1; --e; }
    }
    return csxx_aiv_float(0x3f800000u | (bits & 0x7fffffu));
}
__aicore__ inline float csxx_aiv_logbf(float x, const GpuLane& lane) {
    const uint32_t ax = csxx_aiv_bits(x) & 0x7fffffffu;
    if (ax == 0) return csxx_aiv_float(0xff800000u);
    if (ax >= 0x7f800000u) return csxx_aiv_float(ax);
    int e;
    csxx_aiv_normalize(ax,e);
    return float(e);
}
__aicore__ inline float csxx_aiv_scalbnf(float x, int n, const GpuLane& lane) {
    const uint32_t raw = csxx_aiv_bits(x), ax = raw & 0x7fffffffu;
    if (ax == 0 || ax >= 0x7f800000u) return x;
    int e;
    const float m = csxx_aiv_normalize(ax,e);
    // Saturate before the addition, including INT_MIN and INT_MAX.
    const int k = n < -300 ? -300 : n > 300 ? 300 : n;
    return csxx_aiv_float((raw & 0x80000000u) | csxx_aiv_scale(m,e+k));
}
__aicore__ inline float csxx_aiv_ldexpf(float x, int n, const GpuLane& lane) {
    return csxx_aiv_scalbnf(x,n,lane);
}
__aicore__ inline float csxx_aiv_cbrtf(float x, const GpuLane& lane) {
    const uint32_t raw = csxx_aiv_bits(x), ax = raw & 0x7fffffffu;
    if (ax == 0 || ax >= 0x7f800000u) return x;
    int e;
    float m = csxx_aiv_normalize(ax,e);
    // Factor out whole powers of eight. Newton's method then sees
    // only [1,8), even for a negative exponent or a subnormal operand.
    const int k = e >= 0 ? e/3 : (e-2)/3;
    m *= float(1 << (e-3*k));
    float y = 1.0f + (m-1.0f)/7.0f;
    for (int i = 0; i < 4; ++i) y += (m/(y*y) - y)*(1.0f/3.0f);
    return csxx_aiv_float((raw & 0x80000000u) | csxx_aiv_scale(y,k));
}

// Reduce an atan argument on [0,1] to |r| <= tan(pi/8). The discarded
// term is smaller than |r|^21/21. Split constants avoid cancellation
// in the final rotation back to the original quadrant.
__aicore__ inline float csxx_aiv_atan_unit(float x) {
    bool rotate = x > 0.41421356237309505f;
    float r = rotate ? (x-1.0f)/(x+1.0f) : x;
    float u = -r*r;
    float t = 1.f/3.f + u*(1.f/5.f + u*(1.f/7.f + u*(1.f/9.f + u*(1.f/11.f
            + u*(1.f/13.f + u*(1.f/15.f + u*(1.f/17.f + u/19.f)))))));
    float angle = r + r*u*t;
    return rotate ? 0.7853981256484985f + (angle + 3.7748949774e-8f) : angle;
}
__aicore__ inline float csxx_aiv_atan2f(float y, float x, const GpuLane& lane) {
    const uint32_t ax = csxx_aiv_bits(x) & 0x7fffffffu, ay = csxx_aiv_bits(y) & 0x7fffffffu;
    const uint32_t inf = 0x7f800000u;
    if (ax > inf || ay > inf) return x+y;
    const float a = csxx_aiv_float(ax), b = csxx_aiv_float(ay);
    float angle;
    if (ay == 0) angle = 0.f;
    else if (ax == ay) angle = 0.7853981633974483f;
    else if (ax > ay) angle = csxx_aiv_atan_unit(b/a);
    else angle = 1.570796251296997f + (7.5497899549e-8f - csxx_aiv_atan_unit(a/b));
    if ((csxx_aiv_bits(x) & 0x80000000u) != 0)
        angle = 3.141592502593994f + (1.509957991e-7f - angle);
    return csxx_aiv_copysignf(angle,y,lane);
}
__aicore__ inline float csxx_aiv_atanf(float x, const GpuLane& lane) {
    return csxx_aiv_atan2f(x,1.f,lane);
}
