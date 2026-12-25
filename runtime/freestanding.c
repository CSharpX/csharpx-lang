// CSharpX Freestanding (--no-gc) standalone C runtime.
#define CSXX_FREESTANDING 1
// Zero tracing collector, zero managed heap state, zero shadow-stack frames,
// and zero task scheduler. Provides deterministic traps, static string literal
// and scalar stdio output, 128-bit decimal math, Span/XxHash32/Utf8Parser
// primitives, C FFI symbol resolution, and off-GC NativeMemory / NativeBuffer<T>.

#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE 1
#endif
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#if defined(_MSC_VER) && !defined(_CRT_SECURE_NO_WARNINGS)
#define _CRT_SECURE_NO_WARNINGS
#endif

#ifndef CSXX_WASM_FREESTANDING
#include <ctype.h>
#include <errno.h>
#include <float.h>
#include <inttypes.h>
#include <limits.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#ifndef _WIN32
#include <unistd.h>
#include <dlfcn.h>
#endif
#endif

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <io.h>
#endif

enum {
    FAULT_NULL,
    FAULT_INDEX,
    FAULT_OVERFLOW,
    FAULT_RANGE,
    FAULT_FORMAT,
    FAULT_NULL_ARGUMENT,
    FAULT_ARGUMENT,
    FAULT_IO,
    FAULT_NOT_FOUND,
    FAULT_ACCESS,
    FAULT_DISPOSED,
    FAULT_DLL_NOT_FOUND,
    FAULT_ENTRY_NOT_FOUND,
    FAULT_COUNT
};

static const char *csxx_fault_name(int kind) {
    switch (kind) {
        case FAULT_NULL: return "System.NullReferenceException";
        case FAULT_INDEX: return "System.IndexOutOfRangeException";
        case FAULT_OVERFLOW: return "System.OverflowException";
        case FAULT_RANGE: return "System.ArgumentOutOfRangeException";
        case FAULT_FORMAT: return "System.FormatException";
        case FAULT_NULL_ARGUMENT: return "System.ArgumentNullException";
        case FAULT_ARGUMENT: return "System.ArgumentException";
        case FAULT_IO: return "System.IO.IOException";
        case FAULT_NOT_FOUND: return "System.IO.FileNotFoundException";
        case FAULT_ACCESS: return "System.UnauthorizedAccessException";
        case FAULT_DISPOSED: return "System.ObjectDisposedException";
        case FAULT_DLL_NOT_FOUND: return "System.DllNotFoundException";
        case FAULT_ENTRY_NOT_FOUND: return "System.EntryPointNotFoundException";
        default: return "System.Exception";
    }
}

#ifdef CSXX_FUZZ
void csxx_fuzz_report_crash(const char *reason);
#endif

static _Noreturn void csxx_freestanding_abort(int code) {
#ifdef CSXX_FUZZ
    csxx_fuzz_report_crash("freestanding runtime fault");
#endif
    fflush(stderr);
    fflush(stdout);
#ifdef CSXX_WASM_FREESTANDING
    exit(code);
#else
    _Exit(code);
#endif
}

_Noreturn void csxx_fail(const char *message) {
    size_t length = strlen(message);
    fputs(message, stderr);
    if (!length || message[length - 1] != '\n') fputc('\n', stderr);
    csxx_freestanding_abort(1);
}

#define FAIL(reason) csxx_fail("CSharpX runtime error: " reason)

static _Noreturn void runtime_fault(int kind, const char *detail) {
    fputs("Unhandled exception. ", stderr);
    fputs(csxx_fault_name(kind), stderr);
    if (detail && *detail) {
        fputs(": ", stderr);
        fputs(detail, stderr);
    }
    fputc('\n', stderr);
    csxx_freestanding_abort(134);
}

_Noreturn void csxx_env_exit(int32_t code) {
    csxx_freestanding_abort((int)code);
}

// Read-only ABI mirror for compile-time @.str.N constants in .rodata.
typedef struct {
    void *r0, *r1;
    uint64_t r2;
    uint16_t r3, r4;
    uint32_t r5;
    int32_t bytes, units;
    char data[];
} CsxxConstText;

#if UINTPTR_MAX == UINT64_MAX
_Static_assert(offsetof(CsxxConstText, data) == 40, "LLVM text literal ABI mismatch");
#else
_Static_assert(offsetof(CsxxConstText, data) == 32, "LLVM 32-bit text literal ABI mismatch");
#endif

static void csxx_write_raw(const char *buf, size_t len, int32_t newline, int32_t err) {
    FILE *out = err ? stderr : stdout;
    if (len && fwrite(buf, 1, len, out) != len) FAIL("console write failed");
    if (newline && fputc('\n', out) == EOF) FAIL("console write failed");
    if (fflush(out)) FAIL("console write failed");
}

void csxx_print(void *value, int32_t newline, int32_t err) {
    const CsxxConstText *t = (const CsxxConstText *)value;
    if (t && t->bytes > 0) {
        csxx_write_raw(t->data, (size_t)t->bytes, newline, err);
    } else {
        csxx_write_raw("", 0, newline, err);
    }
}

void csxx_print_i64(int64_t value, int32_t newline, int32_t err) {
    char buf[32];
    int n = snprintf(buf, sizeof buf, "%" PRId64, value);
    csxx_write_raw(buf, n > 0 ? (size_t)n : 0u, newline, err);
}

void csxx_print_u64(uint64_t value, int32_t newline, int32_t err) {
    char buf[32];
    int n = snprintf(buf, sizeof buf, "%" PRIu64, value);
    csxx_write_raw(buf, n > 0 ? (size_t)n : 0u, newline, err);
}

void csxx_print_f64(double value, int32_t single, int32_t newline, int32_t err) {
    if (isnan(value)) {
        csxx_write_raw("NaN", 3, newline, err);
        return;
    }
    if (isinf(value)) {
        if (value < 0) csxx_write_raw("-Infinity", 9, newline, err);
        else csxx_write_raw("Infinity", 8, newline, err);
        return;
    }
    if (value == 0.0) value = 0.0;
    char buf[64];
    int n = snprintf(buf, sizeof buf, "%.*g", single ? 7 : 15, single ? (double)(float)value : value);
    csxx_write_raw(buf, n > 0 ? (size_t)n : 0u, newline, err);
}

void csxx_print_char(int32_t ch, int32_t newline, int32_t err) {
    uint32_t cp = (uint32_t)ch & 0xFFFFu;
    char utf8[4];
    size_t len = 0;
    if (cp < 0x80u) {
        utf8[len++] = (char)cp;
    } else if (cp < 0x800u) {
        utf8[len++] = (char)(0xC0u | (cp >> 6));
        utf8[len++] = (char)(0x80u | (cp & 0x3Fu));
    } else if (cp >= 0xD800u && cp <= 0xDFFFu) {
        utf8[len++] = (char)0xEF;
        utf8[len++] = (char)0xBF;
        utf8[len++] = (char)0xBD;
    } else {
        utf8[len++] = (char)(0xE0u | (cp >> 12));
        utf8[len++] = (char)(0x80u | ((cp >> 6) & 0x3Fu));
        utf8[len++] = (char)(0x80u | (cp & 0x3Fu));
    }
    csxx_write_raw(utf8, len, newline, err);
}

int32_t csxx_equal(void *left, void *right) {
    if (left == right) return 1;
    if (!left || !right) return 0;
    const CsxxConstText *a = (const CsxxConstText *)left;
    const CsxxConstText *b = (const CsxxConstText *)right;
    return a->bytes == b->bytes && memcmp(a->data, b->data, (size_t)a->bytes) == 0;
}

int32_t csxx_strlen(void *value) {
    if (!value) runtime_fault(FAULT_NULL, "null string reference");
    const CsxxConstText *t = (const CsxxConstText *)value;
    return t->units;
}

int32_t csxx_string_char(void *value, int32_t index) {
    if (!value) runtime_fault(FAULT_NULL, "null string reference");
    const CsxxConstText *t = (const CsxxConstText *)value;
    if (index < 0 || index >= t->units) runtime_fault(FAULT_INDEX, "string index out of bounds");
    if (t->bytes == t->units) return (unsigned char)t->data[index];
    const unsigned char *p = (const unsigned char *)t->data;
    const unsigned char *end = p + t->bytes;
    int32_t pos = 0;
    while (p < end) {
        uint32_t cp;
        unsigned char c = *p++;
        if (c < 0x80u) cp = c;
        else if ((c & 0xE0u) == 0xC0u) { cp = ((uint32_t)(c & 0x1Fu) << 6) | (*p++ & 0x3Fu); }
        else if ((c & 0xF0u) == 0xE0u) {
            cp = ((uint32_t)(c & 0x0Fu) << 12) | ((uint32_t)(p[0] & 0x3Fu) << 6) | (p[1] & 0x3Fu);
            p += 2;
        } else {
            cp = ((uint32_t)(c & 0x07u) << 18) | ((uint32_t)(p[0] & 0x3Fu) << 12)
               | ((uint32_t)(p[1] & 0x3Fu) << 6) | (p[2] & 0x3Fu);
            p += 3;
            if (pos == index) return (int32_t)(0xD800u + ((cp - 0x10000u) >> 10));
            if (pos + 1 == index) return (int32_t)(0xDC00u + ((cp - 0x10000u) & 0x3FFu));
            pos += 2;
            continue;
        }
        if (pos == index) return (int32_t)cp;
        ++pos;
    }
    runtime_fault(FAULT_INDEX, "string index out of bounds");
}

int32_t csxx_char_op(int32_t kind, int32_t ch) {
    uint32_t c = (uint32_t)ch & 0xFFFFu;
    switch (kind) {
        case 0: return c >= '0' && c <= '9';
        case 1: return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z');
        case 2: return (c >= '0' && c <= '9') || (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z');
        case 3:
            return c == ' ' || (c >= 0x09u && c <= 0x0Du) || c == 0x85u || c == 0xA0u;
        case 4: return c >= 'A' && c <= 'Z';
        case 5: return c >= 'a' && c <= 'z';
        case 6: return (c >= 'a' && c <= 'z') ? (int32_t)(c - 32u) : (int32_t)c;
        case 7: return (c >= 'A' && c <= 'Z') ? (int32_t)(c + 32u) : (int32_t)c;
        default: return 0;
    }
}

// 128-bit C# decimal arithmetic and stack printing.
typedef struct {
    uint32_t w[3];
    int scale;
    int neg;
} Dec96;

static Dec96 dec_unpack(uint64_t lo, uint64_t hi) {
    Dec96 d;
    d.w[0] = (uint32_t)lo;
    d.w[1] = (uint32_t)(lo >> 32);
    d.w[2] = (uint32_t)hi;
    uint32_t flags = (uint32_t)(hi >> 32);
    d.scale = (int)((flags >> 16) & 0xFFu);
    if (d.scale > 28) d.scale = 28;
    d.neg = (flags >> 31) != 0;
    return d;
}

static void dec_pack(Dec96 d, void *out) {
    if ((d.w[0] | d.w[1] | d.w[2]) == 0) d.neg = 0;
    uint64_t lo = (uint64_t)d.w[0] | ((uint64_t)d.w[1] << 32);
    uint32_t flags = ((uint32_t)(d.neg & 1) << 31) | ((uint32_t)(d.scale & 0xFF) << 16);
    uint64_t hi = (uint64_t)d.w[2] | ((uint64_t)flags << 32);
    uint64_t words[2] = {lo, hi};
    memcpy(out, words, sizeof words);
}

static int mp6_is_zero(const uint32_t m[6]) { return (m[0] | m[1] | m[2] | m[3] | m[4] | m[5]) == 0; }
static int mp6_fits96(const uint32_t m[6]) { return (m[3] | m[4] | m[5]) == 0; }

static int mp6_cmp(const uint32_t a[6], const uint32_t b[6]) {
    for (int i = 5; i >= 0; --i) if (a[i] != b[i]) return a[i] < b[i] ? -1 : 1;
    return 0;
}

static uint32_t mp6_mul10_add(uint32_t m[6], uint32_t digit) {
    uint64_t carry = digit;
    for (int i = 0; i < 6; ++i) {
        uint64_t cur = (uint64_t)m[i] * 10u + carry;
        m[i] = (uint32_t)cur;
        carry = cur >> 32;
    }
    return (uint32_t)carry;
}

static uint32_t mp6_div10(uint32_t m[6]) {
    uint64_t rem = 0;
    for (int i = 5; i >= 0; --i) {
        uint64_t cur = (rem << 32) | m[i];
        m[i] = (uint32_t)(cur / 10u);
        rem = cur % 10u;
    }
    return (uint32_t)rem;
}

static uint32_t mp6_add_u32(uint32_t m[6], uint32_t v) {
    uint64_t carry = v;
    for (int i = 0; i < 6 && carry; ++i) {
        uint64_t cur = (uint64_t)m[i] + carry;
        m[i] = (uint32_t)cur;
        carry = cur >> 32;
    }
    return (uint32_t)carry;
}

static uint32_t mp6_add(uint32_t out[6], const uint32_t a[6], const uint32_t b[6]) {
    uint64_t carry = 0;
    for (int i = 0; i < 6; ++i) {
        uint64_t cur = (uint64_t)a[i] + b[i] + carry;
        out[i] = (uint32_t)cur;
        carry = cur >> 32;
    }
    return (uint32_t)carry;
}

static void mp6_sub(uint32_t out[6], const uint32_t a[6], const uint32_t b[6]) {
    uint64_t borrow = 0;
    for (int i = 0; i < 6; ++i) {
        uint64_t ai = a[i], bi = (uint64_t)b[i] + borrow;
        out[i] = (uint32_t)(ai - bi);
        borrow = ai < bi;
    }
}

static void mp6_shl1(uint32_t m[6]) {
    uint32_t carry = 0;
    for (int i = 0; i < 6; ++i) {
        uint32_t next = m[i] >> 31;
        m[i] = (m[i] << 1) | carry;
        carry = next;
    }
}

static void mp6_divmod(const uint32_t num[6], const uint32_t den[6], uint32_t q[6], uint32_t r[6]) {
    memset(q, 0, 6 * sizeof(uint32_t));
    memset(r, 0, 6 * sizeof(uint32_t));
    for (int bit = 191; bit >= 0; --bit) {
        mp6_shl1(r);
        r[0] |= (num[bit >> 5] >> (bit & 31)) & 1u;
        if (mp6_cmp(r, den) >= 0) {
            mp6_sub(r, r, den);
            q[bit >> 5] |= 1u << (bit & 31);
        }
    }
}

static int mp6_round_to_96(uint32_t m[6], int *scale, uint32_t extra_rem, int extra_sticky) {
    uint32_t last_rem = extra_rem;
    int sticky = extra_sticky;
    int divided = (extra_rem != 0 || extra_sticky != 0);
    while ((*scale > 0 && !mp6_fits96(m)) || *scale > 28) {
        if (divided && last_rem != 0) sticky = 1;
        last_rem = mp6_div10(m);
        divided = 1;
        --(*scale);
    }
    if (divided && (last_rem > 5 || (last_rem == 5 && (sticky || (m[0] & 1u))))) {
        mp6_add_u32(m, 1);
        if (!mp6_fits96(m) && *scale > 0) {
            uint32_t r2 = mp6_div10(m);
            --(*scale);
            if (r2 > 5 || (r2 == 5 && (m[0] & 1u))) mp6_add_u32(m, 1);
        }
    }
    return mp6_fits96(m) && *scale >= 0 && *scale <= 28;
}

int32_t csxx_decimal_cmp(uint64_t alo, uint64_t ahi, uint64_t blo, uint64_t bhi) {
    Dec96 a = dec_unpack(alo, ahi), b = dec_unpack(blo, bhi);
    int az = (a.w[0] | a.w[1] | a.w[2]) == 0, bz = (b.w[0] | b.w[1] | b.w[2]) == 0;
    if (az && bz) return 0;
    if (az) return b.neg ? 1 : -1;
    if (bz) return a.neg ? -1 : 1;
    if (a.neg != b.neg) return a.neg ? -1 : 1;
    uint32_t ma[6] = {a.w[0], a.w[1], a.w[2], 0, 0, 0};
    uint32_t mb[6] = {b.w[0], b.w[1], b.w[2], 0, 0, 0};
    while (a.scale < b.scale) { mp6_mul10_add(ma, 0); ++a.scale; }
    while (b.scale < a.scale) { mp6_mul10_add(mb, 0); ++b.scale; }
    int c = mp6_cmp(ma, mb);
    return a.neg ? -c : c;
}

void csxx_decimal_op(int32_t op, uint64_t alo, uint64_t ahi, uint64_t blo, uint64_t bhi, void *out) {
    memset(out, 0, 16);
    Dec96 a = dec_unpack(alo, ahi), b = dec_unpack(blo, bhi);
    if (op == 1) b.neg ^= 1;
    if (op == 0 || op == 1) {
        uint32_t ma[6] = {a.w[0], a.w[1], a.w[2], 0, 0, 0};
        uint32_t mb[6] = {b.w[0], b.w[1], b.w[2], 0, 0, 0};
        int scale = a.scale > b.scale ? a.scale : b.scale;
        for (int s = a.scale; s < scale; ++s) mp6_mul10_add(ma, 0);
        for (int s = b.scale; s < scale; ++s) mp6_mul10_add(mb, 0);
        uint32_t res[6];
        int neg;
        if (a.neg == b.neg) { mp6_add(res, ma, mb); neg = a.neg; }
        else {
            int c = mp6_cmp(ma, mb);
            if (c >= 0) { mp6_sub(res, ma, mb); neg = c == 0 ? 0 : a.neg; }
            else { mp6_sub(res, mb, ma); neg = b.neg; }
        }
        if (!mp6_round_to_96(res, &scale, 0, 0)) runtime_fault(FAULT_OVERFLOW, "decimal overflow");
        Dec96 d = {{res[0], res[1], res[2]}, scale, neg};
        dec_pack(d, out);
        return;
    }
    if (op == 2) {
        uint32_t prod[6] = {0, 0, 0, 0, 0, 0};
        for (int i = 0; i < 3; ++i) {
            uint64_t carry = 0;
            for (int j = 0; j < 3; ++j) {
                uint64_t cur = (uint64_t)prod[i + j] + (uint64_t)a.w[i] * b.w[j] + carry;
                prod[i + j] = (uint32_t)cur;
                carry = cur >> 32;
            }
            prod[i + 3] = (uint32_t)carry;
        }
        int scale = a.scale + b.scale;
        if (!mp6_round_to_96(prod, &scale, 0, 0)) runtime_fault(FAULT_OVERFLOW, "decimal overflow");
        Dec96 d = {{prod[0], prod[1], prod[2]}, scale, a.neg ^ b.neg};
        dec_pack(d, out);
        return;
    }
    if ((b.w[0] | b.w[1] | b.w[2]) == 0) FAIL("division by zero");
    if (op == 4) {
        uint32_t ma[6] = {a.w[0], a.w[1], a.w[2], 0, 0, 0};
        uint32_t mb[6] = {b.w[0], b.w[1], b.w[2], 0, 0, 0};
        int scale = a.scale > b.scale ? a.scale : b.scale;
        for (int s = a.scale; s < scale; ++s) mp6_mul10_add(ma, 0);
        for (int s = b.scale; s < scale; ++s) mp6_mul10_add(mb, 0);
        uint32_t q[6], r[6];
        mp6_divmod(ma, mb, q, r);
        if (!mp6_round_to_96(r, &scale, 0, 0)) runtime_fault(FAULT_OVERFLOW, "decimal overflow");
        Dec96 d = {{r[0], r[1], r[2]}, scale, a.neg};
        dec_pack(d, out);
        return;
    }
    uint32_t num[6] = {a.w[0], a.w[1], a.w[2], 0, 0, 0};
    uint32_t den[6] = {b.w[0], b.w[1], b.w[2], 0, 0, 0};
    uint32_t q[6], rem[6];
    mp6_divmod(num, den, q, rem);
    int scale = a.scale - b.scale;
    int min_scale = scale > 0 ? scale : 0;
    while ((!mp6_is_zero(rem) || scale < min_scale) && scale < 28) {
        if ((q[3] != 0 || q[2] >= 0x19999999u) && scale >= 0 && mp6_fits96(q)) break;
        uint32_t q_try[6];
        memcpy(q_try, q, sizeof q_try);
        if (mp6_mul10_add(q_try, 0) != 0) break;
        mp6_mul10_add(rem, 0);
        uint32_t dq[6], nrem[6];
        mp6_divmod(rem, den, dq, nrem);
        mp6_add(q, q_try, dq);
        memcpy(rem, nrem, sizeof rem);
        ++scale;
    }
    while (scale < 0) {
        if (mp6_mul10_add(q, 0) != 0 || !mp6_fits96(q)) runtime_fault(FAULT_OVERFLOW, "decimal division overflow");
        if (!mp6_is_zero(rem)) {
            mp6_mul10_add(rem, 0);
            uint32_t dq[6], nrem[6];
            mp6_divmod(rem, den, dq, nrem);
            mp6_add(q, q, dq);
            memcpy(rem, nrem, sizeof rem);
        }
        ++scale;
    }
    uint32_t extra_rem = 0;
    int extra_sticky = 0;
    if (!mp6_is_zero(rem)) {
        uint32_t twice[6];
        uint32_t carry = mp6_add(twice, rem, rem);
        int cmp = carry ? 1 : mp6_cmp(twice, den);
        if (cmp > 0) extra_rem = 6;
        else if (cmp == 0) extra_rem = 5;
        else { extra_rem = 1; extra_sticky = 1; }
    }
    if (!mp6_round_to_96(q, &scale, extra_rem, extra_sticky)) runtime_fault(FAULT_OVERFLOW, "decimal division overflow");
    Dec96 d = {{q[0], q[1], q[2]}, scale, a.neg ^ b.neg};
    dec_pack(d, out);
}

void csxx_decimal_from_i64(int64_t v, int32_t is_unsigned, void *out) {
    Dec96 d = {{0, 0, 0}, 0, 0};
    uint64_t mag;
    if (is_unsigned) mag = (uint64_t)v;
    else if (v < 0) { d.neg = 1; mag = 0u - (uint64_t)v; }
    else mag = (uint64_t)v;
    d.w[0] = (uint32_t)mag;
    d.w[1] = (uint32_t)(mag >> 32);
    dec_pack(d, out);
}

int64_t csxx_decimal_to_i64(uint64_t lo, uint64_t hi, int32_t code, int32_t checked) {
    (void)checked;
    Dec96 d = dec_unpack(lo, hi);
    uint32_t m[6] = {d.w[0], d.w[1], d.w[2], 0, 0, 0};
    while (d.scale > 0) { mp6_div10(m); --d.scale; }
    if ((m[0] | m[1] | m[2]) == 0) return 0;
    if (m[2] != 0) runtime_fault(FAULT_OVERFLOW, "decimal to integer overflow");
    uint64_t mag = (uint64_t)m[0] | ((uint64_t)m[1] << 32);
    if (code == 8 || code < 0) {
        uint64_t max_u = code == 8 ? UINT8_MAX : code == -16 ? UINT16_MAX : code == -32 ? UINT32_MAX : UINT64_MAX;
        if (d.neg || mag > max_u) runtime_fault(FAULT_OVERFLOW, "decimal to integer overflow");
        return (int64_t)mag;
    }
    uint64_t max_pos = code == 108 ? INT8_MAX : code == 16 ? INT16_MAX : code == 32 ? INT32_MAX : INT64_MAX;
    if (mag > max_pos + (uint64_t)d.neg) runtime_fault(FAULT_OVERFLOW, "decimal to integer overflow");
    uint64_t raw = d.neg ? (0u - mag) : mag;
    int64_t res;
    memcpy(&res, &raw, sizeof res);
    return res;
}

double csxx_decimal_to_f64(uint64_t lo, uint64_t hi) {
    Dec96 d = dec_unpack(lo, hi);
    double v = (double)d.w[2] * 18446744073709551616.0 + (double)d.w[1] * 4294967296.0 + (double)d.w[0];
    static const double p10[29] = {
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9,
        1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19,
        1e20, 1e21, 1e22, 1e23, 1e24, 1e25, 1e26, 1e27, 1e28
    };
    if (d.scale > 0) v /= p10[d.scale];
    return d.neg ? -v : v;
}

void csxx_decimal_from_f64(double v, int32_t single, void *out) {
    memset(out, 0, 16);
    if (!isfinite(v)) runtime_fault(FAULT_OVERFLOW, "cannot convert NaN or Infinity to decimal");
    double x = single ? (double)(float)v : v;
    int neg = x < 0.0;
    if (neg) x = -x;
    char buf[64];
    int n = snprintf(buf, sizeof buf, "%.*e", single ? 6 : 14, x);
    if (n <= 0) runtime_fault(FAULT_OVERFLOW, "floating-point value overflows decimal");
    uint32_t m[6] = {0, 0, 0, 0, 0, 0};
    int frac_digits = 0, seen_dot = 0, i = 0;
    while (i < n && buf[i] != 'e' && buf[i] != 'E') {
        if (buf[i] == '.') seen_dot = 1;
        else if (buf[i] >= '0' && buf[i] <= '9') {
            mp6_mul10_add(m, (uint32_t)(buf[i] - '0'));
            if (seen_dot) ++frac_digits;
        }
        ++i;
    }
    int exp10 = 0;
    if (i < n && (buf[i] == 'e' || buf[i] == 'E')) exp10 = atoi(buf + i + 1);
    int scale = frac_digits - exp10;
    while (scale < 0) {
        if (mp6_mul10_add(m, 0) != 0 || !mp6_fits96(m))
            runtime_fault(FAULT_OVERFLOW, "floating-point value overflows decimal");
        ++scale;
    }
    if (!mp6_round_to_96(m, &scale, 0, 0))
        runtime_fault(FAULT_OVERFLOW, "floating-point value overflows decimal");
    Dec96 d = {{m[0], m[1], m[2]}, scale, neg};
    dec_pack(d, out);
}

void csxx_print_decimal(uint64_t lo, uint64_t hi, int32_t newline, int32_t err) {
    Dec96 d = dec_unpack(lo, hi);
    uint32_t m[6] = {d.w[0], d.w[1], d.w[2], 0, 0, 0};
    char rev[64];
    int rlen = 0;
    if (mp6_is_zero(m)) {
        while (rlen <= d.scale) rev[rlen++] = '0';
    } else {
        while (!mp6_is_zero(m)) rev[rlen++] = (char)('0' + mp6_div10(m));
        while (rlen <= d.scale) rev[rlen++] = '0';
    }
    int is_zero = 1;
    for (int i = 0; i < rlen; ++i) if (rev[i] != '0') { is_zero = 0; break; }
    char out[80];
    int pos = 0;
    if (d.neg && !is_zero) out[pos++] = '-';
    int whole = rlen - d.scale;
    for (int i = 0; i < whole; ++i) out[pos++] = rev[rlen - 1 - i];
    if (d.scale > 0) {
        out[pos++] = '.';
        for (int i = 0; i < d.scale; ++i) out[pos++] = rev[d.scale - 1 - i];
    }
    csxx_write_raw(out, (size_t)pos, newline, err);
}

// Span / XxHash32 / BinaryPrimitives / Utf8Parser freestanding primitives.
static inline uint32_t fs_rotl32(uint32_t x, int r) { return (x << r) | (x >> (32 - r)); }
static inline uint32_t fs_read_u32le(const unsigned char *p) {
    uint32_t w;
    memcpy(&w, p, 4);
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    w = __builtin_bswap32(w);
#endif
    return w;
}

uint32_t csxx_xxh32(void *owner, const unsigned char *p, int32_t length, uint32_t seed) {
    (void)owner;
    const uint32_t k1 = 0x9e3779b1U, k2 = 0x85ebca77U, k3 = 0xc2b2ae3dU;
    const uint32_t k4 = 0x27d4eb2fU, k5 = 0x165667b1U;
    int32_t n = length;
    uint32_t h = seed + k5;
    if (n >= 16) {
        uint32_t words[4] = {seed + k1 + k2, seed + k2, seed, seed - k1};
        do {
            for (int j = 0; j < 4; ++j)
                words[j] = fs_rotl32(words[j] + fs_read_u32le(p + 4 * j) * k2, 13) * k1;
            p += 16;
            n -= 16;
        } while (n >= 16);
        h = fs_rotl32(words[0], 1) + fs_rotl32(words[1], 7)
          + fs_rotl32(words[2], 12) + fs_rotl32(words[3], 18);
    }
    h += (uint32_t)length;
    for (; n >= 4; p += 4, n -= 4) h = fs_rotl32(h + fs_read_u32le(p) * k3, 17) * k4;
    for (; n > 0; p++, n--) h = fs_rotl32(h + (uint32_t)(*p) * k5, 11) * k1;
    h = (h ^ (h >> 15)) * k2;
    h = (h ^ (h >> 13)) * k3;
    return h ^ (h >> 16);
}

int32_t csxx_byte_range(void *owner, const unsigned char *data, int32_t length, int32_t lo, int32_t hi) {
    (void)owner;
    unsigned char low = (unsigned char)lo;
    unsigned char width = (unsigned char)((unsigned char)hi - low);
    for (int32_t i = 0; i < length; ++i) {
        if ((unsigned char)(data[i] - low) <= width) return i;
    }
    return -1;
}

int32_t csxx_byte_index(void *owner, const unsigned char *data, int32_t length, int32_t value) {
    (void)owner;
    if (length <= 0) return -1;
    const unsigned char *found = memchr(data, value, (size_t)length);
    return found ? (int32_t)(found - data) : -1;
}

uint64_t csxx_read_u64le(void *owner, const unsigned char *data) {
    (void)owner;
    uint64_t word;
    memcpy(&word, data, sizeof word);
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    word = __builtin_bswap64(word);
#endif
    return word;
}

int32_t csxx_byte_equal(void *left, const unsigned char *a, int32_t n,
                        void *right, const unsigned char *b, int32_t m) {
    (void)left;
    (void)right;
    if (n != m) return 0;
    if (!n || a == b) return 1;
    return memcmp(a, b, (size_t)n) == 0;
}

int32_t csxx_private_equal(void *left, const unsigned char *a,
                           void *right, const unsigned char *b, int32_t n) {
    (void)left;
    (void)right;
    if (!n || a == b) return 1;
    return memcmp(a, b, (size_t)n) == 0;
}

static void fs_store_int(void *dst, int32_t bits, int64_t val) {
    switch (bits) {
        case 8: case 108: { uint8_t v = (uint8_t)val; memcpy(dst, &v, 1); break; }
        case 16: case -16: { uint16_t v = (uint16_t)val; memcpy(dst, &v, 2); break; }
        case 32: case -32: { uint32_t v = (uint32_t)val; memcpy(dst, &v, 4); break; }
        default: memcpy(dst, &val, 8); break;
    }
}

static int fs_parse_utf8_int(const char *data, int32_t length, int32_t bits,
                             int64_t *result, int32_t *consumed) {
    *result = 0;
    if (consumed) *consumed = 0;
    if (!data || length <= 0) return -1;
    const unsigned char *p = (const unsigned char *)data;
    const unsigned char *end = p + length;
    if (!consumed) {
        while (p < end && (*p == ' ' || (*p >= 9 && *p <= 13))) ++p;
    }
    int neg = 0;
    if (p < end && (!consumed || bits == 108 || bits == 16 || bits == 32 || bits == 64)) {
        if (*p == '-') { neg = 1; ++p; }
        else if (*p == '+') { ++p; }
    }
    const unsigned char *start = p;
    uint64_t mag = 0;
    int overflow = 0;
    while (p < end && (unsigned)(*p - '0') < 10u) {
        unsigned d = (unsigned)(*p++ - '0');
        if (mag > UINT64_MAX / 10u || (mag == UINT64_MAX / 10u && d > UINT64_MAX % 10u)) overflow = 1;
        else mag = mag * 10u + d;
    }
    if (p == start) return -1;
    if (!consumed) {
        while (p < end && (*p == ' ' || (*p >= 9 && *p <= 13))) ++p;
        if (p != end) return -1;
    }
    uint64_t limit;
    if (bits == 8 || bits < 0)
        limit = neg ? 0u : bits == 8 ? UINT8_MAX : bits == -16 ? UINT16_MAX : bits == -32 ? UINT32_MAX : UINT64_MAX;
    else
        limit = (uint64_t)(bits == 108 ? INT8_MAX : bits == 16 ? INT16_MAX : bits == 32 ? INT32_MAX : INT64_MAX) + (uint64_t)neg;
    if (overflow || mag > limit) return -2;
    uint64_t raw = neg ? (0u - mag) : mag;
    memcpy(result, &raw, sizeof raw);
    if (consumed) *consumed = (int32_t)(p - (const unsigned char *)data);
    return 0;
}

int64_t csxx_parse_utf8(void *owner, const char *data, int32_t length, int32_t bits) {
    (void)owner;
    int64_t val = 0;
    int rc = fs_parse_utf8_int(data, length, bits, &val, NULL);
    if (rc == -1) runtime_fault(FAULT_FORMAT, "invalid integer");
    if (rc == -2) runtime_fault(FAULT_OVERFLOW, "integer out of range");
    return val;
}

int32_t csxx_try_utf8(void *owner, const char *data, int32_t length, int32_t bits,
                      void *output, void *consumed) {
    (void)owner;
    int64_t val = 0;
    int32_t cnt = 0;
    int rc = fs_parse_utf8_int(data, length, bits, &val, consumed ? &cnt : NULL);
    fs_store_int(output, bits, val);
    if (consumed) fs_store_int(consumed, 32, cnt);
    return rc == 0;
}

// Clocks & environment scalars.
int64_t csxx_timestamp(void) {
#if defined(CSXX_WASM_FREESTANDING)
    return 0;
#elif defined(_WIN32)
    LARGE_INTEGER q;
    QueryPerformanceCounter(&q);
    return (int64_t)q.QuadPart;
#else
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000000000LL + (int64_t)ts.tv_nsec;
#endif
}

int64_t csxx_utc_now_ticks(void) {
#if defined(CSXX_WASM_FREESTANDING)
    return 621355968000000000LL;
#elif defined(_WIN32)
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    uint64_t t = ((uint64_t)ft.dwHighDateTime << 32) | ft.dwLowDateTime;
    return (int64_t)(t + 504911232000000000ULL);
#else
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (int64_t)ts.tv_sec * 10000000LL + (int64_t)(ts.tv_nsec / 100) + 621355968000000000LL;
#endif
}

int32_t csxx_local_offset_minutes(int64_t ticks) {
    (void)ticks;
    return 0;
}

int64_t csxx_env_info(int32_t code) {
    switch (code) {
        case 0: // ProcessorCount
#if defined(_WIN32)
        { SYSTEM_INFO si; GetSystemInfo(&si); return si.dwNumberOfProcessors > 0 ? si.dwNumberOfProcessors : 1; }
#elif defined(_SC_NPROCESSORS_ONLN) && !defined(CSXX_WASM_FREESTANDING)
        { long n = sysconf(_SC_NPROCESSORS_ONLN); return n > 0 ? n : 1; }
#else
            return 1;
#endif
        case 1: // ProcessId
#if defined(_WIN32)
            return (int64_t)GetCurrentProcessId();
#elif !defined(CSXX_WASM_FREESTANDING)
            return (int64_t)getpid();
#else
            return 1;
#endif
        case 2: // IsWindows
#if defined(_WIN32)
            return 1;
#else
            return 0;
#endif
        case 7: // SystemPageSize
#if defined(_WIN32)
        { SYSTEM_INFO si; GetSystemInfo(&si); return si.dwPageSize > 0 ? (int64_t)si.dwPageSize : 4096; }
#elif defined(_SC_PAGESIZE) && !defined(CSXX_WASM_FREESTANDING)
        { long pg = sysconf(_SC_PAGESIZE); return pg > 0 ? (int64_t)pg : 4096; }
#elif defined(CSXX_WASM_FREESTANDING)
            return 65536;
#else
            return 4096;
#endif
        default: // TickCount64
            return csxx_timestamp() / 1000000LL;
    }
}

static _Thread_local int32_t csxx_fs_last_pinvoke_error;

void csxx_capture_last_error(void) {
#if defined(_WIN32)
    csxx_fs_last_pinvoke_error = (int32_t)GetLastError();
#else
    csxx_fs_last_pinvoke_error = (int32_t)errno;
#endif
}

int32_t csxx_get_last_error(void) {
    return csxx_fs_last_pinvoke_error;
}

void csxx_set_last_error(int32_t err) {
    csxx_fs_last_pinvoke_error = err;
}

int32_t csxx_get_system_error(void) {
#if defined(_WIN32)
    return (int32_t)GetLastError();
#else
    return (int32_t)errno;
#endif
}

void csxx_set_system_error(int32_t err) {
#if defined(_WIN32)
    SetLastError((DWORD)err);
#else
    errno = (int)err;
#endif
}

// GC-free C FFI & unmanaged Marshal primitives.
static _Thread_local const void *csxx_fs_ffi_frame;

const void *csxx_ffi_enter(const void *frame) {
    const void *prev = csxx_fs_ffi_frame;
    csxx_fs_ffi_frame = frame;
    return prev;
}

void csxx_ffi_leave(const void *prev) { csxx_fs_ffi_frame = prev; }
const void *csxx_ffi_current(void) { return csxx_fs_ffi_frame; }

void *csxx_ffi_resolve(void **slot, const char *lib_name, const char *sym_name) {
    void *cached = __atomic_load_n(slot, __ATOMIC_ACQUIRE);
    if (cached) return cached;
#if defined(__wasm__)
    (void)lib_name;
    (void)sym_name;
    runtime_fault(FAULT_DLL_NOT_FOUND, "dynamic libraries are unsupported on WebAssembly");
#elif defined(_WIN32)
    HMODULE h = LoadLibraryA(lib_name);
    if (!h) runtime_fault(FAULT_DLL_NOT_FOUND, lib_name);
    FARPROC fn = GetProcAddress(h, sym_name);
    if (!fn) runtime_fault(FAULT_ENTRY_NOT_FOUND, sym_name);
    __atomic_store_n(slot, (void *)(uintptr_t)fn, __ATOMIC_RELEASE);
    return (void *)(uintptr_t)fn;
#else
    void *h = dlopen(lib_name, RTLD_NOW | RTLD_LOCAL);
    if (!h && !strchr(lib_name, '/')) {
        char cand[256];
#ifdef __APPLE__
        const char *const pats[] = {"lib%s.dylib", "%s.dylib", "/usr/lib/lib%s.dylib", NULL};
#else
        const char *const pats[] = {"lib%s.so", "%s.so", "lib%s.so.6", "lib%s.so.0", NULL};
#endif
        for (int i = 0; pats[i] && !h; ++i) {
            snprintf(cand, sizeof cand, pats[i], lib_name);
            h = dlopen(cand, RTLD_NOW | RTLD_LOCAL);
        }
    }
    if (!h) runtime_fault(FAULT_DLL_NOT_FOUND, lib_name);
    dlerror();
    void *fn = dlsym(h, sym_name);
    if (dlerror() || !fn) runtime_fault(FAULT_ENTRY_NOT_FOUND, sym_name);
    __atomic_store_n(slot, fn, __ATOMIC_RELEASE);
    return fn;
#endif
}

int64_t csxx_marshal_alloc(int64_t size) {
    if (size < 0) runtime_fault(FAULT_RANGE, "negative unmanaged allocation size");
    if ((uint64_t)size > (uint64_t)(SIZE_MAX - 1u)) runtime_fault(FAULT_OVERFLOW, "unmanaged allocation size overflow");
    void *mem = calloc(1u, size == 0 ? 1u : (size_t)size);
    if (!mem) FAIL("out of memory");
    return (int64_t)(uintptr_t)mem;
}

void csxx_marshal_free(int64_t ptr) {
    if (ptr) free((void *)(uintptr_t)ptr);
}

int64_t csxx_marshal_str_to_utf8(void *str_obj) {
    if (!str_obj) return 0;
    const CsxxConstText *t = (const CsxxConstText *)str_obj;
    char *mem = malloc((size_t)t->bytes + 1u);
    if (!mem) FAIL("out of memory");
    memcpy(mem, t->data, (size_t)t->bytes);
    mem[t->bytes] = '\0';
    return (int64_t)(uintptr_t)mem;
}

int64_t csxx_marshal_read(int64_t raw_ptr, int32_t offset, int32_t width) {
    if (!raw_ptr) runtime_fault(FAULT_NULL, "attempted to read from IntPtr.Zero");
    const unsigned char *p = (const unsigned char *)(uintptr_t)raw_ptr + (ptrdiff_t)offset;
    switch (width) {
        case 1: { uint8_t v = 0; memcpy(&v, p, 1); return (int64_t)v; }
        case 2: { int16_t v = 0; memcpy(&v, p, 2); return (int64_t)v; }
        case 4: { int32_t v = 0; memcpy(&v, p, 4); return (int64_t)v; }
        case 8: { int64_t v = 0; memcpy(&v, p, 8); return v; }
        default: { intptr_t v = 0; memcpy(&v, p, sizeof v); return (int64_t)v; }
    }
}

double csxx_round_f64(double x, int32_t digits, int32_t mode) {
    if (digits < 0 || digits > 15) runtime_fault(FAULT_RANGE, "rounding digits must be between 0 and 15");
    if (mode < 0 || mode > 4) runtime_fault(FAULT_ARGUMENT, "invalid MidpointRounding value");
    if (!isfinite(x) || fabs(x) >= 1e16) return x;
    static const double p10[16] = {
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7,
        1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15
    };
    double scale = p10[digits];
    double int_part = trunc(x);
    double scaled = (x - int_part) * scale;
    double r = 0.0;
    switch (mode) {
    case 0: {
        double fl = floor(scaled);
        double diff = scaled - fl;
        if (diff > 0.5) fl += 1.0;
        else if (diff == 0.5) {
            double total_even = int_part * scale + fl;
            if (fmod(fabs(total_even), 2.0) != 0.0) fl += 1.0;
        }
        r = fl;
        break;
    }
    case 1: {
        double ax = fabs(scaled);
        double fl = floor(ax);
        if (ax - fl >= 0.5) fl += 1.0;
        r = copysign(fl, scaled);
        break;
    }
    case 2: r = trunc(scaled); break;
    case 3: {
        double total = x * scale;
        return copysign(floor(total) / scale, x == 0.0 ? x : floor(total));
    }
    case 4: {
        double total = x * scale;
        return copysign(ceil(total) / scale, x == 0.0 ? x : ceil(total));
    }
    }
    double res = int_part + r / scale;
    return res == 0.0 ? copysign(0.0, x) : res;
}

void csxx_decimal_round(uint64_t lo, uint64_t hi, int32_t digits, int32_t mode, void *out) {
    memset(out, 0, 16);
    if (digits < 0 || digits > 28) runtime_fault(FAULT_RANGE, "decimal rounding digits must be between 0 and 28");
    if (mode < 0 || mode > 4) runtime_fault(FAULT_ARGUMENT, "invalid MidpointRounding value");
    Dec96 d = dec_unpack(lo, hi);
    if (d.scale <= digits) {
        dec_pack(d, out);
        return;
    }
    uint32_t m[6] = {d.w[0], d.w[1], d.w[2], 0, 0, 0};
    uint32_t last_rem = 0;
    int sticky = 0;
    while (d.scale > digits) {
        if (last_rem != 0) sticky = 1;
        last_rem = mp6_div10(m);
        --d.scale;
    }
    int has_frac = (last_rem != 0 || sticky != 0);
    int inc = 0;
    switch (mode) {
    case 0: inc = last_rem > 5 || (last_rem == 5 && (sticky || (m[0] & 1u))); break;
    case 1: inc = last_rem >= 5; break;
    case 2: inc = 0; break;
    case 3: inc = d.neg && has_frac; break;
    case 4: inc = !d.neg && has_frac; break;
    }
    if (inc) mp6_add_u32(m, 1);
    d.w[0] = m[0];
    d.w[1] = m[1];
    d.w[2] = m[2];
    dec_pack(d, out);
}

void csxx_marshal_write(int64_t raw_ptr, int32_t offset, int32_t width, int64_t value) {
    if (!raw_ptr) runtime_fault(FAULT_NULL, "attempted to write to IntPtr.Zero");
    unsigned char *p = (unsigned char *)(uintptr_t)raw_ptr + (ptrdiff_t)offset;
    switch (width) {
        case 1: { uint8_t v = (uint8_t)value; memcpy(p, &v, 1); break; }
        case 2: { int16_t v = (int16_t)value; memcpy(p, &v, 2); break; }
        case 4: { int32_t v = (int32_t)value; memcpy(p, &v, 4); break; }
        case 8: { memcpy(p, &value, 8); break; }
        default: { intptr_t v = (intptr_t)value; memcpy(p, &v, sizeof v); break; }
    }
}
