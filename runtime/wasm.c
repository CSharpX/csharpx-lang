// Freestanding WebAssembly (wasm32-unknown-unknown & wasm32-wasip1) C runtime prelude.
// Provides linear-memory allocation, string/math/format primitives, and WASI/host stdio
// without requiring an external wasi-sdk sysroot on the developer machine.
#define CSXX_WASM_FREESTANDING 1

#include <stddef.h>
#include <stdint.h>
#include <limits.h>
#include <float.h>
#include <stdarg.h>
#include <stdatomic.h>

typedef long ssize_t;
typedef int pid_t;

#define PRId64 "lld"
#define PRIu64 "llu"
#define PRIx64 "llx"
#define PRIX64 "llX"
#define PRId32 "d"
#define PRIu32 "u"

static int csxx_wasm_errno_val;
#define errno csxx_wasm_errno_val
#define EPERM 1
#define ENOENT 2
#define EINTR 4
#define EIO 5
#define EACCES 13
#define EEXIST 17
#define EISDIR 21
#define EINVAL 22
#define ERANGE 34

#define EOF (-1)
#define FE_TONEAREST 0
static int fegetround(void) { return FE_TONEAREST; }
static int fesetround(int mode) { (void)mode; return 0; }

#define NAN (__builtin_nanf(""))
#define INFINITY (__builtin_inff())
#define HUGE_VAL (__builtin_huge_val())
#define isnan(x) __builtin_isnan(x)
#define isinf(x) __builtin_isinf(x)
#define isfinite(x) __builtin_isfinite(x)
#define fabs(x) __builtin_fabs(x)
#define sqrt(x) __builtin_sqrt(x)
#define trunc(x) __builtin_trunc(x)
#define floor(x) __builtin_floor(x)
#define ceil(x) __builtin_ceil(x)
#define copysign(x, y) __builtin_copysign((x), (y))

static double fmod(double x, double y) {
    if (__builtin_isnan(x) || __builtin_isnan(y) || __builtin_isinf(x) || y == 0.0) return (double)NAN;
    if (__builtin_isinf(y)) return x;
    return x - __builtin_trunc(x / y) * y;
}

// Linear-memory allocator backed by __builtin_wasm_memory_grow.
extern unsigned char __heap_base;

typedef struct WasmBlock {
    size_t size;
    int free_flag;
    size_t pad;
    struct WasmBlock *next;
} WasmBlock;

static uintptr_t wasm_heap_top;
static uintptr_t wasm_heap_limit;
static WasmBlock *wasm_free_head;

static void wasm_heap_init(void) {
    if (!wasm_heap_top) {
        uintptr_t base = (uintptr_t)&__heap_base;
        wasm_heap_top = (base + 15u) & ~(uintptr_t)15u;
        wasm_heap_limit = (uintptr_t)__builtin_wasm_memory_size(0) * (uintptr_t)65536u;
    }
}

void *malloc(size_t size) {
    wasm_heap_init();
    size_t aligned = ((size ? size : 16u) + 15u) & ~(size_t)15u;
    WasmBlock **prev = &wasm_free_head;
    for (WasmBlock *cur = wasm_free_head; cur; cur = cur->next) {
        if (cur->free_flag && cur->size >= aligned) {
            cur->free_flag = 0;
            *prev = cur->next;
            cur->next = NULL;
            return (unsigned char *)cur + 16;
        }
        prev = &cur->next;
    }
    size_t total = 16u + aligned;
    if (wasm_heap_top + total > wasm_heap_limit) {
        size_t need = (wasm_heap_top + total) - wasm_heap_limit;
        size_t pages = (need + 65535u) / 65536u;
        if (pages < 4u) pages = 4u;
        if (__builtin_wasm_memory_grow(0, pages) == (size_t)-1) return NULL;
        wasm_heap_limit = (uintptr_t)__builtin_wasm_memory_size(0) * (uintptr_t)65536u;
    }
    WasmBlock *blk = (WasmBlock *)wasm_heap_top;
    wasm_heap_top += total;
    blk->size = aligned;
    blk->free_flag = 0;
    blk->pad = 0;
    blk->next = NULL;
    return (unsigned char *)blk + 16;
}

void free(void *ptr) {
    if (!ptr) return;
    WasmBlock *blk = (WasmBlock *)((unsigned char *)ptr - 16);
    if (blk->free_flag) return;
    blk->free_flag = 1;
    blk->next = wasm_free_head;
    wasm_free_head = blk;
}

void *memset(void *dst, int c, size_t n) {
    unsigned char *d = (unsigned char *)dst;
    unsigned char v = (unsigned char)c;
    for (size_t i = 0; i < n; ++i) d[i] = v;
    return dst;
}

void *memcpy(void *dst, const void *src, size_t n) {
    unsigned char *d = (unsigned char *)dst;
    const unsigned char *s = (const unsigned char *)src;
    for (size_t i = 0; i < n; ++i) d[i] = s[i];
    return dst;
}

void *memmove(void *dst, const void *src, size_t n) {
    unsigned char *d = (unsigned char *)dst;
    const unsigned char *s = (const unsigned char *)src;
    if (d < s || d >= s + n) {
        for (size_t i = 0; i < n; ++i) d[i] = s[i];
    } else if (d > s) {
        for (size_t i = n; i > 0; --i) d[i - 1] = s[i - 1];
    }
    return dst;
}

int memcmp(const void *a, const void *b, size_t n) {
    const unsigned char *pa = (const unsigned char *)a;
    const unsigned char *pb = (const unsigned char *)b;
    for (size_t i = 0; i < n; ++i) {
        if (pa[i] != pb[i]) return (int)pa[i] - (int)pb[i];
    }
    return 0;
}

void *memchr(const void *s, int c, size_t n) {
    const unsigned char *p = (const unsigned char *)s;
    unsigned char target = (unsigned char)c;
    for (size_t i = 0; i < n; ++i) {
        if (p[i] == target) return (void *)(p + i);
    }
    return NULL;
}

void *calloc(size_t nmemb, size_t size) {
    if (nmemb && size > ((size_t)-1) / nmemb) return NULL;
    size_t total = nmemb * size;
    void *p = malloc(total);
    if (p) memset(p, 0, total);
    return p;
}

void *realloc(void *ptr, size_t size) {
    if (!ptr) return malloc(size);
    if (!size) { free(ptr); return NULL; }
    WasmBlock *blk = (WasmBlock *)((unsigned char *)ptr - 16);
    if (blk->size >= size) return ptr;
    void *next = malloc(size);
    if (!next) return NULL;
    memcpy(next, ptr, blk->size);
    free(ptr);
    return next;
}

size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) ++n;
    return n;
}

int strcmp(const char *a, const char *b) {
    while (*a && *a == *b) { ++a; ++b; }
    return (int)(unsigned char)*a - (int)(unsigned char)*b;
}

int strncmp(const char *a, const char *b, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        if (a[i] != b[i] || !a[i]) return (int)(unsigned char)a[i] - (int)(unsigned char)b[i];
    }
    return 0;
}

int tolower(int c) { return (c >= 'A' && c <= 'Z') ? (c + ('a' - 'A')) : c; }
int toupper(int c) { return (c >= 'a' && c <= 'z') ? (c - ('a' - 'A')) : c; }
int isdigit(int c) { return c >= '0' && c <= '9'; }
int isalpha(int c) { return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z'); }
int isalnum(int c) { return isalpha(c) || isdigit(c); }
int isspace(int c) { return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f' || c == '\v'; }
int isxdigit(int c) { return isdigit(c) || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'); }

int strncasecmp(const char *a, const char *b, size_t n) {
    for (size_t i = 0; i < n; ++i) {
        int ca = tolower((unsigned char)a[i]);
        int cb = tolower((unsigned char)b[i]);
        if (ca != cb || !ca) return ca - cb;
    }
    return 0;
}

char *strcpy(char *dst, const char *src) {
    char *d = dst;
    while ((*d++ = *src++) != '\0') {}
    return dst;
}

char *strcat(char *dst, const char *src) {
    char *d = dst + strlen(dst);
    while ((*d++ = *src++) != '\0') {}
    return dst;
}

char *strchr(const char *s, int c) {
    char target = (char)c;
    for (;; ++s) {
        if (*s == target) return (char *)s;
        if (!*s) return NULL;
    }
}

char *strstr(const char *h, const char *n) {
    if (!*n) return (char *)h;
    size_t nl = strlen(n);
    for (; *h; ++h) {
        if (*h == *n && !strncmp(h, n, nl)) return (char *)h;
    }
    return NULL;
}

size_t strspn(const char *s, const char *accept) {
    size_t n = 0;
    while (s[n] && strchr(accept, s[n])) ++n;
    return n;
}

size_t strcspn(const char *s, const char *reject) {
    size_t n = 0;
    while (s[n] && !strchr(reject, s[n])) ++n;
    return n;
}

char *strpbrk(const char *s, const char *accept) {
    for (; *s; ++s) {
        if (strchr(accept, *s)) return (char *)s;
    }
    return NULL;
}

int atoi(const char *s) {
    while (isspace((unsigned char)*s)) ++s;
    int neg = 0;
    if (*s == '-' || *s == '+') neg = (*s++ == '-');
    int val = 0;
    while (isdigit((unsigned char)*s)) val = val * 10 + (*s++ - '0');
    return neg ? -val : val;
}

static double wasm_pow10(int exp) {
    double r = 1.0;
    double base = exp < 0 ? 0.1 : 10.0;
    int e = exp < 0 ? -exp : exp;
    while (e > 0) {
        if (e & 1) r *= base;
        base *= base;
        e >>= 1;
    }
    return r;
}

double strtod(const char *nptr, char **endptr) {
    const char *p = nptr;
    while (isspace((unsigned char)*p)) ++p;
    int neg = 0;
    if (*p == '-' || *p == '+') neg = (*p++ == '-');
    if (!strncasecmp(p, "infinity", 8)) {
        if (endptr) *endptr = (char *)(p + 8);
        return neg ? -(double)INFINITY : (double)INFINITY;
    }
    if (!strncasecmp(p, "inf", 3)) {
        if (endptr) *endptr = (char *)(p + 3);
        return neg ? -(double)INFINITY : (double)INFINITY;
    }
    if (!strncasecmp(p, "nan", 3)) {
        if (endptr) *endptr = (char *)(p + 3);
        return (double)NAN;
    }
    const char *digits_start = p;
    double val = 0.0;
    int any = 0;
    while (isdigit((unsigned char)*p)) {
        val = val * 10.0 + (double)(*p - '0');
        ++p;
        any = 1;
    }
    int frac_exp = 0;
    if (*p == '.') {
        ++p;
        while (isdigit((unsigned char)*p)) {
            val = val * 10.0 + (double)(*p - '0');
            --frac_exp;
            ++p;
            any = 1;
        }
    }
    if (!any) {
        if (endptr) *endptr = (char *)nptr;
        return 0.0;
    }
    int exp = 0;
    if (*p == 'e' || *p == 'E') {
        const char *ep = p + 1;
        int eneg = 0;
        if (*ep == '-' || *ep == '+') eneg = (*ep++ == '-');
        if (isdigit((unsigned char)*ep)) {
            while (isdigit((unsigned char)*ep)) {
                if (exp < 10000) exp = exp * 10 + (*ep - '0');
                ++ep;
            }
            if (eneg) exp = -exp;
            p = ep;
        }
    }
    (void)digits_start;
    int total_exp = frac_exp + exp;
    if (total_exp > 308) {
        errno = ERANGE;
        val = (double)HUGE_VAL;
    } else if (total_exp < -324) {
        val = 0.0;
    } else if (total_exp != 0) {
        val *= wasm_pow10(total_exp);
    }
    if (endptr) *endptr = (char *)p;
    return neg ? -val : val;
}

float strtof(const char *nptr, char **endptr) {
    double d = strtod(nptr, endptr);
    return (float)d;
}

// Freestanding formatting (supports %s, %d, %u, %lld, %llu, %llx, %llX, %zu, %.*f, %.*g, %.*G).
static void wasm_fmt_putc(char *dst, size_t size, size_t *pos, char c) {
    if (*pos + 1 < size) dst[*pos] = c;
    (*pos)++;
}

static void wasm_fmt_uint(char *dst, size_t size, size_t *pos, uint64_t val, int base, int upper, int min_digits) {
    char rev[64];
    int n = 0;
    const char *alphabet = upper ? "0123456789ABCDEF" : "0123456789abcdef";
    if (val == 0 && min_digits > 0) {
        rev[n++] = '0';
    } else {
        while (val > 0) {
            rev[n++] = alphabet[val % (uint64_t)base];
            val /= (uint64_t)base;
        }
    }
    while (n < min_digits && n < (int)sizeof(rev)) rev[n++] = '0';
    for (int i = n - 1; i >= 0; --i) wasm_fmt_putc(dst, size, pos, rev[i]);
}

static void wasm_fmt_float(char *dst, size_t size, size_t *pos, double val, char spec, int prec) {
    if (isnan(val)) {
        const char *s = (spec == 'G' || spec == 'F') ? "NAN" : "nan";
        while (*s) wasm_fmt_putc(dst, size, pos, *s++);
        return;
    }
    if (val < 0.0 || (val == 0.0 && (1.0 / val) < 0.0)) {
        wasm_fmt_putc(dst, size, pos, '-');
        val = -val;
    }
    if (isinf(val)) {
        const char *s = (spec == 'G' || spec == 'F') ? "INF" : "inf";
        while (*s) wasm_fmt_putc(dst, size, pos, *s++);
        return;
    }
    if (prec < 0) prec = 6;
    if (spec == 'f' || spec == 'F') {
        if (prec > 18) prec = 18;
        double scale = wasm_pow10(prec);
        double scaled = val * scale + 0.5;
        uint64_t whole = (uint64_t)(scaled / scale);
        uint64_t frac = (uint64_t)(scaled - (double)whole * scale);
        wasm_fmt_uint(dst, size, pos, whole, 10, 0, 1);
        if (prec > 0) {
            wasm_fmt_putc(dst, size, pos, '.');
            wasm_fmt_uint(dst, size, pos, frac, 10, 0, prec);
        }
        return;
    }
    // %g / %G
    if (prec == 0) prec = 1;
    if (prec > 17) prec = 17;
    if (val == 0.0) {
        wasm_fmt_putc(dst, size, pos, '0');
        return;
    }
    int exp10 = 0;
    double norm = val;
    while (norm >= 10.0) { norm *= 0.1; ++exp10; }
    while (norm > 0.0 && norm < 1.0) { norm *= 10.0; --exp10; }
    double scale = wasm_pow10(prec - 1);
    uint64_t sig = (uint64_t)(norm * scale + 0.5);
    uint64_t top = (uint64_t)(10.0 * scale + 0.5);
    if (sig >= top) { sig /= 10; ++exp10; }
    char digits[32];
    for (int i = prec - 1; i >= 0; --i) {
        digits[i] = (char)('0' + (sig % 10u));
        sig /= 10u;
    }
    int len = prec;
    while (len > 1 && digits[len - 1] == '0') --len;
    if (exp10 >= -4 && exp10 < prec) {
        int int_digits = exp10 + 1;
        if (int_digits <= 0) {
            wasm_fmt_putc(dst, size, pos, '0');
            wasm_fmt_putc(dst, size, pos, '.');
            for (int z = 0; z < -int_digits; ++z) wasm_fmt_putc(dst, size, pos, '0');
            for (int i = 0; i < len; ++i) wasm_fmt_putc(dst, size, pos, digits[i]);
        } else {
            for (int i = 0; i < int_digits; ++i) {
                wasm_fmt_putc(dst, size, pos, i < len ? digits[i] : '0');
            }
            if (len > int_digits) {
                wasm_fmt_putc(dst, size, pos, '.');
                for (int i = int_digits; i < len; ++i) wasm_fmt_putc(dst, size, pos, digits[i]);
            }
        }
    } else {
        wasm_fmt_putc(dst, size, pos, digits[0]);
        if (len > 1) {
            wasm_fmt_putc(dst, size, pos, '.');
            for (int i = 1; i < len; ++i) wasm_fmt_putc(dst, size, pos, digits[i]);
        }
        wasm_fmt_putc(dst, size, pos, spec == 'G' ? 'E' : 'e');
        wasm_fmt_putc(dst, size, pos, exp10 < 0 ? '-' : '+');
        int aexp = exp10 < 0 ? -exp10 : exp10;
        wasm_fmt_uint(dst, size, pos, (uint64_t)aexp, 10, 0, 2);
    }
}

int vsnprintf(char *dst, size_t size, const char *fmt, va_list ap) {
    size_t pos = 0;
    for (const char *p = fmt; *p; ++p) {
        if (*p != '%') {
            wasm_fmt_putc(dst, size, &pos, *p);
            continue;
        }
        ++p;
        if (*p == '%') {
            wasm_fmt_putc(dst, size, &pos, '%');
            continue;
        }
        int prec = -1;
        if (*p == '.') {
            ++p;
            if (*p == '*') {
                prec = va_arg(ap, int);
                ++p;
            } else {
                prec = 0;
                while (isdigit((unsigned char)*p)) prec = prec * 10 + (*p++ - '0');
            }
        }
        int wide = 0; // 0=int, 1=long/size_t, 2=long long
        if (*p == 'z') { wide = 1; ++p; }
        else if (*p == 'l') {
            ++p;
            if (*p == 'l') { wide = 2; ++p; }
            else wide = 1;
        }
        char spec = *p;
        if (!spec) break;
        if (spec == 's') {
            const char *s = va_arg(ap, const char *);
            if (!s) s = "(null)";
            for (int i = 0; s[i] && (prec < 0 || i < prec); ++i)
                wasm_fmt_putc(dst, size, &pos, s[i]);
        } else if (spec == 'c') {
            char c = (char)va_arg(ap, int);
            wasm_fmt_putc(dst, size, &pos, c);
        } else if (spec == 'd' || spec == 'i') {
            int64_t v = wide == 2 ? va_arg(ap, long long) : (wide == 1 ? (int64_t)va_arg(ap, long) : (int64_t)va_arg(ap, int));
            uint64_t mag;
            if (v < 0) {
                wasm_fmt_putc(dst, size, &pos, '-');
                mag = (uint64_t)(-(v + 1)) + 1u;
            } else {
                mag = (uint64_t)v;
            }
            wasm_fmt_uint(dst, size, &pos, mag, 10, 0, prec < 0 ? 1 : prec);
        } else if (spec == 'u' || spec == 'x' || spec == 'X') {
            uint64_t v = wide == 2 ? va_arg(ap, unsigned long long)
                       : (wide == 1 ? (uint64_t)va_arg(ap, unsigned long) : (uint64_t)va_arg(ap, unsigned int));
            int base = spec == 'u' ? 10 : 16;
            wasm_fmt_uint(dst, size, &pos, v, base, spec == 'X', prec < 0 ? 1 : prec);
        } else if (spec == 'f' || spec == 'F' || spec == 'g' || spec == 'G') {
            double v = va_arg(ap, double);
            wasm_fmt_float(dst, size, &pos, v, spec, prec);
        }
    }
    if (size > 0) dst[pos < size ? pos : size - 1] = '\0';
    return (int)pos;
}

int snprintf(char *dst, size_t size, const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(dst, size, fmt, ap);
    va_end(ap);
    return n;
}

// Freestanding stdio + WASI snapshot_preview1 / linear-memory stdout capture.
typedef struct {
    int fd;
    int err;
} FILE;

static FILE wasm_stdin_s = {0, 0};
static FILE wasm_stdout_s = {1, 0};
static FILE wasm_stderr_s = {2, 0};
static FILE *stdin = &wasm_stdin_s;
static FILE *stdout = &wasm_stdout_s;
static FILE *stderr = &wasm_stderr_s;

static char *wasm_stdout_buf;
static size_t wasm_stdout_used;
static size_t wasm_stdout_cap;

__attribute__((visibility("default")))
const char *csxx_wasm_stdout_ptr(void) {
    return wasm_stdout_buf ? wasm_stdout_buf : "";
}

__attribute__((visibility("default")))
int32_t csxx_wasm_stdout_len(void) {
    return (int32_t)wasm_stdout_used;
}

#ifdef __wasi__
typedef struct {
    const void *buf;
    size_t len;
} WasiCiovec;

__attribute__((import_module("wasi_snapshot_preview1"), import_name("fd_write")))
extern int32_t __wasi_fd_write(int32_t fd, const WasiCiovec *iovs, size_t iovs_len, size_t *nwritten);

__attribute__((import_module("wasi_snapshot_preview1"), import_name("proc_exit"), noreturn))
extern void __wasi_proc_exit(int32_t code);
#endif

static void wasm_emit_bytes(int fd, const unsigned char *data, size_t len) {
    if (!len) return;
#ifdef __wasi__
    WasiCiovec iov = {data, len};
    size_t written = 0;
    (void)__wasi_fd_write(fd == 2 ? 2 : 1, &iov, 1, &written);
#else
    (void)fd;
#endif
    if (wasm_stdout_used + len + 1 > wasm_stdout_cap) {
        size_t next = wasm_stdout_cap ? wasm_stdout_cap * 2 : 1024;
        while (next < wasm_stdout_used + len + 1) next *= 2;
        char *grown = (char *)realloc(wasm_stdout_buf, next);
        if (grown) {
            wasm_stdout_buf = grown;
            wasm_stdout_cap = next;
        }
    }
    if (wasm_stdout_buf && wasm_stdout_used + len < wasm_stdout_cap) {
        memcpy(wasm_stdout_buf + wasm_stdout_used, data, len);
        wasm_stdout_used += len;
        wasm_stdout_buf[wasm_stdout_used] = '\0';
    }
}

size_t fwrite(const void *ptr, size_t size, size_t nmemb, FILE *stream) {
    size_t total = size * nmemb;
    wasm_emit_bytes(stream ? stream->fd : 1, (const unsigned char *)ptr, total);
    return nmemb;
}

size_t fread(void *ptr, size_t size, size_t nmemb, FILE *stream) {
    (void)ptr; (void)size; (void)nmemb; (void)stream;
    return 0;
}

int fputc(int c, FILE *stream) {
    unsigned char b = (unsigned char)c;
    wasm_emit_bytes(stream ? stream->fd : 1, &b, 1);
    return (unsigned char)c;
}

int fputs(const char *s, FILE *stream) {
    wasm_emit_bytes(stream ? stream->fd : 1, (const unsigned char *)s, strlen(s));
    return 0;
}

int fprintf(FILE *stream, const char *fmt, ...) {
    char stack_buf[512];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(stack_buf, sizeof stack_buf, fmt, ap);
    va_end(ap);
    if (n > 0) {
        size_t count = (size_t)n < sizeof(stack_buf) ? (size_t)n : sizeof(stack_buf) - 1;
        wasm_emit_bytes(stream ? stream->fd : 1, (const unsigned char *)stack_buf, count);
    }
    return n;
}

int fflush(FILE *stream) { (void)stream; return 0; }
int ferror(FILE *stream) { return stream ? stream->err : 0; }
int fileno(FILE *stream) { return stream ? stream->fd : -1; }
int getchar(void) { return EOF; }
int getc_unlocked(FILE *stream) { (void)stream; return EOF; }
void flockfile(FILE *stream) { (void)stream; }
void funlockfile(FILE *stream) { (void)stream; }
char *fgets(char *s, int n, FILE *stream) { (void)s; (void)n; (void)stream; return NULL; }
FILE *fopen(const char *path, const char *mode) { (void)path; (void)mode; errno = ENOENT; return NULL; }
FILE *fdopen(int fd, const char *mode) { (void)fd; (void)mode; errno = ENOENT; return NULL; }
int fclose(FILE *stream) { (void)stream; return 0; }

struct stat {
    int st_mode;
    int64_t st_size;
};
#define S_ISREG(m) (0)
#define S_ISDIR(m) (0)
#define O_RDONLY 0
#define O_WRONLY 1
#define O_CREAT 64
#define O_EXCL 128
#define O_TRUNC 512
#define O_CLOEXEC 0
static int stat(const char *p, struct stat *st) { (void)p; (void)st; errno = ENOENT; return -1; }
static int fstat(int fd, struct stat *st) { (void)fd; (void)st; errno = ENOENT; return -1; }
static int open(const char *p, int flags, ...) { (void)p; (void)flags; errno = ENOENT; return -1; }
static int close(int fd) { (void)fd; return 0; }

char *getenv(const char *name) { (void)name; return NULL; }

typedef void (*WasmAtExitFn)(void);
static WasmAtExitFn wasm_atexit_fns[8];
static int wasm_atexit_count;

int atexit(void (*fn)(void)) {
    if (wasm_atexit_count < 8) wasm_atexit_fns[wasm_atexit_count++] = fn;
    return 0;
}

_Noreturn void _Exit(int code) {
#ifdef __wasi__
    __wasi_proc_exit((int32_t)code);
#else
    (void)code;
    __builtin_trap();
#endif
}

_Noreturn void exit(int code) {
    while (wasm_atexit_count > 0) {
        WasmAtExitFn fn = wasm_atexit_fns[--wasm_atexit_count];
        if (fn) fn();
    }
    _Exit(code);
}

#ifdef __wasi__
int main(int argc, char **argv);
__attribute__((visibility("default")))
void _start(void) {
    int rc = main(0, NULL);
    exit(rc);
}
#endif
