// CSharpX Kernel (--bare-metal / <RuntimeProfile>Kernel</RuntimeProfile>) zero-libc runtime.
// Requires ONLY compiler-provided freestanding <stdint.h> and <stddef.h>.
// Zero OS headers, zero stdio/stdlib/errno/time/dlfcn, zero tracing GC, zero shadow stack.
#define CSXX_FREESTANDING 1
#define CSXX_KERNEL_RUNTIME 1

#include <stddef.h>
#include <stdint.h>

// Optional user [PanicHandler] lowered by the compiler as:
//   void csxx_user_panic_handler(const uint8_t *msg, int32_t len)
#if defined(__ELF__) || defined(__MACH__)
__attribute__((weak)) void csxx_user_panic_handler(const uint8_t *msg, int32_t len);
#else
static void (*csxx_user_panic_handler)(const uint8_t *msg, int32_t len) = 0;
#endif

static size_t csxx_k_strlen(const char *s) {
    if (!s) return 0;
    size_t n = 0;
    while (s[n] != '\0') ++n;
    return n;
}

static void csxx_k_memcpy(void *dst, const void *src, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    const uint8_t *s = (const uint8_t *)src;
    for (size_t i = 0; i < n; ++i) d[i] = s[i];
}

static void csxx_k_memmove(void *dst, const void *src, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    const uint8_t *s = (const uint8_t *)src;
    if (d == s || n == 0) return;
    if (d < s) {
        for (size_t i = 0; i < n; ++i) d[i] = s[i];
    } else {
        for (size_t i = n; i > 0; --i) d[i - 1] = s[i - 1];
    }
}

static void csxx_k_memset(void *dst, int c, size_t n) {
    uint8_t *d = (uint8_t *)dst;
    uint8_t v = (uint8_t)c;
    for (size_t i = 0; i < n; ++i) d[i] = v;
}

static int csxx_k_memcmp(const void *a, const void *b, size_t n) {
    const uint8_t *pa = (const uint8_t *)a;
    const uint8_t *pb = (const uint8_t *)b;
    for (size_t i = 0; i < n; ++i) {
        if (pa[i] != pb[i]) return pa[i] < pb[i] ? -1 : 1;
    }
    return 0;
}

#ifdef CSXX_BARE_METAL_TARGET
// Provide freestanding memory primitives expected by LLVM backend lowerings when linking -nostdlib.
__attribute__((weak)) void *memcpy(void *dst, const void *src, size_t n) {
    csxx_k_memcpy(dst, src, n);
    return dst;
}
__attribute__((weak)) void *memmove(void *dst, const void *src, size_t n) {
    csxx_k_memmove(dst, src, n);
    return dst;
}
__attribute__((weak)) void *memset(void *dst, int c, size_t n) {
    csxx_k_memset(dst, c, n);
    return dst;
}
__attribute__((weak)) int memcmp(const void *a, const void *b, size_t n) {
    return csxx_k_memcmp(a, b, n);
}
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
        case FAULT_DISPOSED: return "System.ObjectDisposedException";
        default: return "System.Exception";
    }
}

_Noreturn void csxx_fail(const char *message) {
    const char *msg = message ? message : "kernel panic";
    if (csxx_user_panic_handler) {
        size_t len = csxx_k_strlen(msg);
        if (len > 0x7FFFFFFFu) len = 0x7FFFFFFFu;
        csxx_user_panic_handler((const uint8_t *)msg, (int32_t)len);
    }
    __builtin_trap();
}

#define FAIL(reason) csxx_fail("CSharpX kernel panic: " reason)

static _Noreturn void runtime_fault(int kind, const char *detail) {
    const char *msg = (detail && *detail) ? detail : csxx_fault_name(kind);
    csxx_fail(msg);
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

int32_t csxx_equal(void *left, void *right) {
    if (left == right) return 1;
    if (!left || !right) return 0;
    const CsxxConstText *a = (const CsxxConstText *)left;
    const CsxxConstText *b = (const CsxxConstText *)right;
    return a->bytes == b->bytes && csxx_k_memcmp(a->data, b->data, (size_t)a->bytes) == 0;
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
        case 3: return c == ' ' || (c >= 0x09u && c <= 0x0Du) || c == 0x85u || c == 0xA0u;
        case 4: return c >= 'A' && c <= 'Z';
        case 5: return c >= 'a' && c <= 'z';
        case 6: return (c >= 'a' && c <= 'z') ? (int32_t)(c - 32u) : (int32_t)c;
        case 7: return (c >= 'A' && c <= 'Z') ? (int32_t)(c + 32u) : (int32_t)c;
        default: return 0;
    }
}

void *csxx_span_data(void *owner) { (void)owner; return NULL; }
void *csxx_span_words(void *owner, int32_t shift) { (void)owner; (void)shift; return NULL; }
void *csxx_span_elements(void *owner, int64_t stride) { (void)owner; (void)stride; return NULL; }

void csxx_span_move(void *dst_owner, uint8_t *dst_ptr, void *src_owner, const uint8_t *src_ptr, int32_t count) {
    (void)dst_owner;
    (void)src_owner;
    if (count > 0 && dst_ptr && src_ptr) csxx_k_memmove(dst_ptr, src_ptr, (size_t)count);
}

void csxx_span_fill(void *owner, uint8_t *ptr, int32_t count, int32_t value) {
    (void)owner;
    if (count > 0 && ptr) csxx_k_memset(ptr, value & 0xFF, (size_t)count);
}

int32_t csxx_byte_index(void *owner, const uint8_t *ptr, int32_t len, int32_t target) {
    (void)owner;
    uint8_t needle = (uint8_t)target;
    for (int32_t i = 0; i < len; ++i) {
        if (ptr[i] == needle) return i;
    }
    return -1;
}

int32_t csxx_byte_range(void *owner, const uint8_t *ptr, int32_t len, int32_t lo, int32_t hi) {
    (void)owner;
    uint8_t low = (uint8_t)lo, high = (uint8_t)hi;
    for (int32_t i = 0; i < len; ++i) {
        uint8_t b = ptr[i];
        if (b >= low && b <= high) return i;
    }
    return -1;
}

int32_t csxx_byte_equal(void *ao, const uint8_t *ap, int32_t al, void *bo, const uint8_t *bp, int32_t bl) {
    (void)ao;
    (void)bo;
    if (al != bl) return 0;
    if (al <= 0 || ap == bp) return 1;
    return csxx_k_memcmp(ap, bp, (size_t)al) == 0;
}

static uint32_t csxx_rotl32(uint32_t x, int r) { return (x << r) | (x >> (32 - r)); }
static uint32_t csxx_read_u32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
}

int32_t csxx_xxh32(void *owner, const uint8_t *data, int32_t length, int32_t seed_i) {
    (void)owner;
    const uint32_t P1 = 0x9E3779B1u, P2 = 0x85EBCA77u, P3 = 0xC2B2AE3Du, P4 = 0x27D4EB2Fu, P5 = 0x165667B1u;
    uint32_t seed = (uint32_t)seed_i;
    const uint8_t *p = data;
    const uint8_t *end = data + (length > 0 ? length : 0);
    uint32_t h32;
    if (length >= 16) {
        const uint8_t *limit = end - 16;
        uint32_t v1 = seed + P1 + P2, v2 = seed + P2, v3 = seed, v4 = seed - P1;
        do {
            v1 = csxx_rotl32(v1 + csxx_read_u32_le(p) * P2, 13) * P1; p += 4;
            v2 = csxx_rotl32(v2 + csxx_read_u32_le(p) * P2, 13) * P1; p += 4;
            v3 = csxx_rotl32(v3 + csxx_read_u32_le(p) * P2, 13) * P1; p += 4;
            v4 = csxx_rotl32(v4 + csxx_read_u32_le(p) * P2, 13) * P1; p += 4;
        } while (p <= limit);
        h32 = csxx_rotl32(v1, 1) + csxx_rotl32(v2, 7) + csxx_rotl32(v3, 12) + csxx_rotl32(v4, 18);
    } else {
        h32 = seed + P5;
    }
    h32 += (uint32_t)(length > 0 ? length : 0);
    while (p + 4 <= end) {
        h32 = csxx_rotl32(h32 + csxx_read_u32_le(p) * P3, 17) * P4;
        p += 4;
    }
    while (p < end) {
        h32 = csxx_rotl32(h32 + (*p++) * P5, 11) * P1;
    }
    h32 ^= h32 >> 15;
    h32 *= P2;
    h32 ^= h32 >> 13;
    h32 *= P3;
    h32 ^= h32 >> 16;
    return (int32_t)h32;
}

int32_t csxx_try_utf8(void *owner, const uint8_t *ptr, int32_t len, int32_t bits, int64_t *out_val, int32_t *out_consumed) {
    (void)owner;
    *out_val = 0;
    *out_consumed = 0;
    if (!ptr || len <= 0) return 0;
    int32_t i = 0;
    int neg = 0;
    if (ptr[i] == '+' || ptr[i] == '-') {
        neg = (ptr[i] == '-');
        ++i;
    }
    if (i >= len || ptr[i] < '0' || ptr[i] > '9') return 0;
    int is_unsigned = (bits >= 100);
    int width = is_unsigned ? (bits - 100) : bits;
    if (neg && is_unsigned) {
        int32_t z = i;
        while (z < len && ptr[z] == '0') ++z;
        if (z == i || (z < len && ptr[z] >= '0' && ptr[z] <= '9')) return 0;
        *out_val = 0;
        *out_consumed = z;
        return 1;
    }
    uint64_t max_mag;
    if (is_unsigned) {
        max_mag = (width == 64) ? UINT64_MAX : ((1ULL << width) - 1ULL);
    } else {
        uint64_t pos_max = (width == 64) ? 0x7FFFFFFFFFFFFFFFULL : ((1ULL << (width - 1)) - 1ULL);
        max_mag = neg ? (pos_max + 1ULL) : pos_max;
    }
    uint64_t acc = 0;
    while (i < len && ptr[i] >= '0' && ptr[i] <= '9') {
        uint64_t d = (uint64_t)(ptr[i] - '0');
        if (acc > (max_mag - d) / 10ULL) return 0;
        acc = acc * 10ULL + d;
        ++i;
    }
    *out_consumed = i;
    if (is_unsigned) {
        *out_val = (int64_t)acc;
    } else if (neg) {
        *out_val = (acc == 0x8000000000000000ULL) ? INT64_MIN : -(int64_t)acc;
    } else {
        *out_val = (int64_t)acc;
    }
    return 1;
}

int64_t csxx_parse_utf8(void *owner, const uint8_t *ptr, int32_t len, int32_t bits) {
    int64_t val = 0;
    int32_t consumed = 0;
    if (!csxx_try_utf8(owner, ptr, len, bits, &val, &consumed) || consumed != len) {
        runtime_fault(FAULT_FORMAT, "invalid UTF-8 integer");
    }
    return val;
}

void *csxx_ffi_enter(void *frame) { return frame; }
void csxx_ffi_leave(void *saved) { (void)saved; }
void *csxx_ffi_current(void) { return NULL; }

__attribute__((noreturn)) void csxx_kernel_halt(void) {
    for (;;) {
#if defined(__x86_64__) || defined(__i386__)
        __asm__ volatile("hlt");
#elif defined(__aarch64__) || defined(__arm__)
        __asm__ volatile("wfe");
#elif defined(__riscv)
        __asm__ volatile("wfi");
#else
        __asm__ volatile("" ::: "memory");
#endif
    }
}
