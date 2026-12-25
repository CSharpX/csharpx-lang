// CSharpX built-in coverage-guided evolutionary fuzzing engine (`csxx fuzz`).
// Implements SanitizerCoverage `trace-pc-guard` + `trace-cmp` callbacks,
// AFL/libFuzzer-style hit-count bucketing, TORC value-profile mutations,
// corpus persistence, and deterministic crash reproducer emission.

#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE 1
#endif
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif

#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <fcntl.h>
#ifndef _WIN32
#include <unistd.h>
#include <signal.h>
#include <dirent.h>
#include <sys/stat.h>
#else
#include <io.h>
#include <direct.h>
#endif

extern void csxx_fuzz_setup(void);
extern int32_t csxx_fuzz_one_input(const uint8_t *data, int32_t len);

#ifndef CSXX_FREESTANDING
void *csxx_fuzz_make_byte_array(const uint8_t *data, int32_t len) {
    Array *arr = (Array *)csxx_array(len, 1, NULL);
    if (arr && len > 0) {
        memcpy(arr->data, data, (size_t)len);
    }
    return arr;
}
#endif

enum {
    CSXX_FUZZ_MAX_GUARDS = 262144,
    CSXX_FUZZ_TORC_SIZE = 256,
    CSXX_FUZZ_MAX_CORPUS = 8192,
    CSXX_FUZZ_CRASH_EXIT = 77
};

static uint8_t g_fuzz_edge_hits[CSXX_FUZZ_MAX_GUARDS];
static uint8_t g_fuzz_best_mask[CSXX_FUZZ_MAX_GUARDS];
static uint32_t g_fuzz_num_guards = 1;

typedef struct {
    uint8_t len;
    uint8_t bytes[8];
} FuzzTorcEntry;

static FuzzTorcEntry g_fuzz_torc[CSXX_FUZZ_TORC_SIZE];
static uint32_t g_fuzz_torc_cursor = 0;
static uint32_t g_fuzz_torc_count = 0;

static FuzzTorcEntry g_fuzz_consts[CSXX_FUZZ_TORC_SIZE];
static uint32_t g_fuzz_consts_count = 0;

static const uint8_t * volatile g_fuzz_active_data = NULL;
static volatile int32_t g_fuzz_active_len = 0;
static volatile int g_fuzz_in_target = 0;
static volatile int g_fuzz_crash_saved = 0;
static char g_fuzz_artifact_dir[1024] = ".";

#ifdef _WIN32
// PE/COFF linkers do not auto-synthesize __start_* / __stop_* symbols.
// LLVM SanitizerCoverage places guard arrays in .SCOV$GM (align 4) and passes
// ((char *)&__start___sancov_guards + 8, &__stop___sancov_guards) to guard_init.
#if defined(_MSC_VER)
#pragma section(".SCOV$GA", read, write)
#pragma section(".SCOV$GZ", read, write)
__declspec(allocate(".SCOV$GA")) uint64_t __start___sancov_guards = 0;
__declspec(allocate(".SCOV$GZ")) uint32_t __stop___sancov_guards = 0;
#else
__attribute__((section(".SCOV$GA"))) uint64_t __start___sancov_guards = 0;
__attribute__((section(".SCOV$GZ"))) uint32_t __stop___sancov_guards = 0;
#endif
#endif

void __sanitizer_cov_trace_pc_guard_init(uint32_t *start, uint32_t *stop) {
    if (start == stop || *start) return;
    for (uint32_t *p = start; p < stop; ++p) {
        if (g_fuzz_num_guards < CSXX_FUZZ_MAX_GUARDS) {
            *p = g_fuzz_num_guards++;
        } else {
            *p = (g_fuzz_num_guards % (CSXX_FUZZ_MAX_GUARDS - 1)) + 1;
        }
    }
}

void __sanitizer_cov_trace_pc_guard(uint32_t *guard) {
    if (!g_fuzz_in_target) return;
    uint32_t idx = *guard;
    if (idx > 0 && idx < CSXX_FUZZ_MAX_GUARDS) {
        uint8_t v = g_fuzz_edge_hits[idx];
        if (v < 255) g_fuzz_edge_hits[idx] = (uint8_t)(v + 1);
    }
}

static void csxx_fuzz_record_torc(uint64_t val, uint8_t len) {
    if (!g_fuzz_in_target) return;
    uint32_t slot = g_fuzz_torc_cursor++ & (CSXX_FUZZ_TORC_SIZE - 1);
    g_fuzz_torc[slot].len = len;
    for (uint8_t i = 0; i < len; ++i) {
        g_fuzz_torc[slot].bytes[i] = (uint8_t)((val >> (i * 8)) & 0xFFu);
    }
    if (g_fuzz_torc_count < CSXX_FUZZ_TORC_SIZE) ++g_fuzz_torc_count;
    if (len > 1 && val <= 0xFFu) {
        uint32_t s1 = g_fuzz_torc_cursor++ & (CSXX_FUZZ_TORC_SIZE - 1);
        g_fuzz_torc[s1].len = 1;
        g_fuzz_torc[s1].bytes[0] = (uint8_t)val;
        if (g_fuzz_torc_count < CSXX_FUZZ_TORC_SIZE) ++g_fuzz_torc_count;
    } else if (len > 2 && val <= 0xFFFFu) {
        uint32_t s2 = g_fuzz_torc_cursor++ & (CSXX_FUZZ_TORC_SIZE - 1);
        g_fuzz_torc[s2].len = 2;
        g_fuzz_torc[s2].bytes[0] = (uint8_t)(val & 0xFFu);
        g_fuzz_torc[s2].bytes[1] = (uint8_t)((val >> 8) & 0xFFu);
        if (g_fuzz_torc_count < CSXX_FUZZ_TORC_SIZE) ++g_fuzz_torc_count;
    }
}

static void csxx_fuzz_add_const_raw(uint64_t val, uint8_t len) {
    uint8_t bytes[8] = {0};
    for (uint8_t i = 0; i < len; ++i) {
        bytes[i] = (uint8_t)((val >> (i * 8)) & 0xFFu);
    }
    for (uint32_t i = 0; i < g_fuzz_consts_count; ++i) {
        if (g_fuzz_consts[i].len == len && memcmp(g_fuzz_consts[i].bytes, bytes, len) == 0) {
            return;
        }
    }
    if (g_fuzz_consts_count < CSXX_FUZZ_TORC_SIZE) {
        g_fuzz_consts[g_fuzz_consts_count].len = len;
        memcpy(g_fuzz_consts[g_fuzz_consts_count].bytes, bytes, len);
        ++g_fuzz_consts_count;
    }
}

static void csxx_fuzz_record_const(uint64_t val, uint8_t len) {
    if (!g_fuzz_in_target) return;
    csxx_fuzz_add_const_raw(val, len);
    if (len > 1 && val <= 0xFFu) {
        csxx_fuzz_add_const_raw(val, 1);
    } else if (len > 2 && val <= 0xFFFFu) {
        csxx_fuzz_add_const_raw(val, 2);
    }
}

void __sanitizer_cov_trace_cmp1(uint8_t a, uint8_t b) {
    if (a != b) { csxx_fuzz_record_torc(a, 1); csxx_fuzz_record_torc(b, 1); }
}
void __sanitizer_cov_trace_const_cmp1(uint8_t a, uint8_t b) {
    if (a != b) { csxx_fuzz_record_const(a, 1); csxx_fuzz_record_torc(b, 1); }
}
void __sanitizer_cov_trace_cmp2(uint16_t a, uint16_t b) {
    if (a != b) { csxx_fuzz_record_torc(a, 2); csxx_fuzz_record_torc(b, 2); }
}
void __sanitizer_cov_trace_const_cmp2(uint16_t a, uint16_t b) {
    if (a != b) { csxx_fuzz_record_const(a, 2); csxx_fuzz_record_torc(b, 2); }
}
void __sanitizer_cov_trace_cmp4(uint32_t a, uint32_t b) {
    if (a != b) { csxx_fuzz_record_torc(a, 4); csxx_fuzz_record_torc(b, 4); }
}
void __sanitizer_cov_trace_const_cmp4(uint32_t a, uint32_t b) {
    if (a != b) { csxx_fuzz_record_const(a, 4); csxx_fuzz_record_torc(b, 4); }
}
void __sanitizer_cov_trace_cmp8(uint64_t a, uint64_t b) {
    if (a != b) { csxx_fuzz_record_torc(a, 8); csxx_fuzz_record_torc(b, 8); }
}
void __sanitizer_cov_trace_const_cmp8(uint64_t a, uint64_t b) {
    if (a != b) { csxx_fuzz_record_const(a, 8); csxx_fuzz_record_torc(b, 8); }
}
void __sanitizer_cov_trace_switch(uint64_t val, uint64_t *cases) {
    if (!g_fuzz_in_target || !cases) return;
    uint64_t count = cases[0];
    uint8_t width_bytes = (uint8_t)((cases[1] + 7) / 8);
    if (width_bytes == 0 || width_bytes > 8) width_bytes = 4;
    for (uint64_t i = 0; i < count && i < 16; ++i) {
        if (cases[2 + i] != val) {
            csxx_fuzz_record_const(cases[2 + i], width_bytes);
        }
    }
}
void __sanitizer_cov_trace_div4(uint32_t val) { (void)val; }
void __sanitizer_cov_trace_div8(uint64_t val) { (void)val; }
void __sanitizer_cov_trace_gep(uintptr_t idx) { (void)idx; }

static uint64_t csxx_fuzz_fnv1a(const uint8_t *data, size_t len) {
    uint64_t h = 14695981039346656037ULL;
    for (size_t i = 0; i < len; ++i) {
        h ^= (uint64_t)data[i];
        h *= 1099511628211ULL;
    }
    return h;
}

static void csxx_fuzz_hex16(uint64_t val, char out[17]) {
    static const char hex[] = "0123456789abcdef";
    for (int i = 15; i >= 0; --i) {
        out[i] = hex[val & 0xFu];
        val >>= 4;
    }
    out[16] = '\0';
}

static void csxx_fuzz_write_crash_async_safe(const char *reason) {
    if (g_fuzz_crash_saved) return;
    g_fuzz_crash_saved = 1;
    const uint8_t *buf = (const uint8_t *)g_fuzz_active_data;
    int32_t len = g_fuzz_active_len;
    if (!buf || len < 0) len = 0;

    char hash[17];
    csxx_fuzz_hex16(csxx_fuzz_fnv1a(buf, (size_t)len), hash);

    char path[1152];
    size_t dlen = 0;
    while (g_fuzz_artifact_dir[dlen] && dlen < 1000) {
        path[dlen] = g_fuzz_artifact_dir[dlen];
        ++dlen;
    }
    if (dlen > 0 && path[dlen - 1] != '/' && path[dlen - 1] != '\\') {
        path[dlen++] = '/';
    }
    const char *prefix = "crash-";
    for (size_t i = 0; prefix[i]; ++i) path[dlen++] = prefix[i];
    for (size_t i = 0; i < 16; ++i) path[dlen++] = hash[i];
    path[dlen] = '\0';

#ifndef _WIN32
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd >= 0) {
        size_t off = 0;
        while (off < (size_t)len) {
            ssize_t w = write(fd, buf + off, (size_t)len - off);
            if (w <= 0) break;
            off += (size_t)w;
        }
        close(fd);
    }
    const char *hdr = "\ncsxx fuzz: CRASH detected (";
    write(STDERR_FILENO, hdr, strlen(hdr));
    if (reason) write(STDERR_FILENO, reason, strlen(reason));
    const char *mid = ") -> saved reproducer to ";
    write(STDERR_FILENO, mid, strlen(mid));
    write(STDERR_FILENO, path, dlen);
    write(STDERR_FILENO, "\n", 1);
#else
    FILE *fp = fopen(path, "wb");
    if (fp) {
        if (len > 0) fwrite(buf, 1, (size_t)len, fp);
        fclose(fp);
    }
    fprintf(stderr, "\ncsxx fuzz: CRASH detected (%s) -> saved reproducer to %s\n",
            reason ? reason : "fault", path);
    fflush(stderr);
#endif
}

void csxx_fuzz_report_crash(const char *reason) {
    if (g_fuzz_in_target) {
        csxx_fuzz_write_crash_async_safe(reason);
        _Exit(CSXX_FUZZ_CRASH_EXIT);
    }
}

#ifndef _WIN32
static void csxx_fuzz_signal_handler(int sig) {
    const char *name = "signal";
    switch (sig) {
        case SIGABRT: name = "SIGABRT"; break;
        case SIGSEGV: name = "SIGSEGV"; break;
        case SIGBUS:  name = "SIGBUS"; break;
        case SIGFPE:  name = "SIGFPE"; break;
        case SIGILL:  name = "SIGILL"; break;
#ifdef SIGTRAP
        case SIGTRAP: name = "SIGTRAP"; break;
#endif
        default: break;
    }
    if (g_fuzz_in_target) {
        csxx_fuzz_write_crash_async_safe(name);
    }
    _Exit(CSXX_FUZZ_CRASH_EXIT);
}

static void csxx_fuzz_install_signals(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = csxx_fuzz_signal_handler;
    sigemptyset(&sa.sa_mask);
    sigaction(SIGABRT, &sa, NULL);
    sigaction(SIGSEGV, &sa, NULL);
    sigaction(SIGBUS, &sa, NULL);
    sigaction(SIGFPE, &sa, NULL);
    sigaction(SIGILL, &sa, NULL);
#ifdef SIGTRAP
    sigaction(SIGTRAP, &sa, NULL);
#endif
}
#else
static void csxx_fuzz_install_signals(void) {}
#endif

static uint8_t csxx_fuzz_bucket(uint8_t hits) {
    if (hits == 0) return 0;
    if (hits == 1) return 1;
    if (hits == 2) return 2;
    if (hits == 3) return 4;
    if (hits < 8) return 8;
    if (hits < 16) return 16;
    if (hits < 32) return 32;
    if (hits < 128) return 64;
    return 128;
}

typedef struct {
    uint8_t *data;
    int32_t len;
} FuzzItem;

static FuzzItem g_fuzz_corpus[CSXX_FUZZ_MAX_CORPUS];
static size_t g_fuzz_corpus_len = 0;

static void csxx_fuzz_add_corpus(const uint8_t *data, int32_t len, const char *persist_dir) {
    if (g_fuzz_corpus_len >= CSXX_FUZZ_MAX_CORPUS) return;
    uint8_t *copy = (uint8_t *)malloc((size_t)(len > 0 ? len : 1));
    if (!copy) return;
    if (len > 0) memcpy(copy, data, (size_t)len);
    g_fuzz_corpus[g_fuzz_corpus_len].data = copy;
    g_fuzz_corpus[g_fuzz_corpus_len].len = len;
    ++g_fuzz_corpus_len;

    if (persist_dir && persist_dir[0]) {
        char hash[17];
        csxx_fuzz_hex16(csxx_fuzz_fnv1a(data, (size_t)len), hash);
        char path[1200];
        snprintf(path, sizeof(path), "%s/corpus-%s", persist_dir, hash);
        FILE *fp = fopen(path, "wb");
        if (fp) {
            if (len > 0) fwrite(data, 1, (size_t)len, fp);
            fclose(fp);
        }
    }
}

static uint64_t csxx_fuzz_rng(uint64_t *state) {
    uint64_t x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    return x * 2685821657736338717ULL;
}

static int32_t csxx_fuzz_mutate(
    uint8_t *buf,
    int32_t len,
    int32_t max_len,
    uint64_t *rng
) {
    static const uint8_t interesting[] = {
        0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x7F, 0x80, 0xFE, 0xFF,
        '\n', '\r', '\t', ' ', '0', '9', 'A', 'F', 'U', 'Z', 'a', 'z', '{', '}', '[', ']', ':'
    };
    uint64_t r0 = csxx_fuzz_rng(rng);
    uint32_t steps = (r0 & 1u) ? 1u : ((uint32_t)((r0 >> 1) % 3u) + 2u);
    for (uint32_t step = 0; step < steps; ++step) {
        uint32_t op = (uint32_t)(csxx_fuzz_rng(rng) % 8u);
        if (len == 0) op = 4;
        switch (op) {
            case 0: { // Flip single bit
                int32_t pos = (int32_t)(csxx_fuzz_rng(rng) % (uint64_t)len);
                buf[pos] ^= (uint8_t)(1u << (csxx_fuzz_rng(rng) & 7u));
                break;
            }
            case 1: { // Interesting byte replacement
                int32_t pos = (int32_t)(csxx_fuzz_rng(rng) % (uint64_t)len);
                buf[pos] = interesting[csxx_fuzz_rng(rng) % sizeof(interesting)];
                break;
            }
            case 2: { // Small arithmetic delta
                int32_t pos = (int32_t)(csxx_fuzz_rng(rng) % (uint64_t)len);
                int8_t delta = (int8_t)((int)(csxx_fuzz_rng(rng) % 71u) - 35);
                if (delta == 0) delta = 1;
                buf[pos] = (uint8_t)(buf[pos] + (uint8_t)delta);
                break;
            }
            case 3: { // Constant dictionary or TORC comparison value overwrite (LE or BE)
                const FuzzTorcEntry *e = NULL;
                if (g_fuzz_consts_count > 0 && (g_fuzz_torc_count == 0 || (csxx_fuzz_rng(rng) % 4u) != 0)) {
                    e = &g_fuzz_consts[csxx_fuzz_rng(rng) % g_fuzz_consts_count];
                } else if (g_fuzz_torc_count > 0) {
                    e = &g_fuzz_torc[csxx_fuzz_rng(rng) % g_fuzz_torc_count];
                }
                if (e != NULL) {
                    int32_t elen = (int32_t)e->len;
                    if (elen > 0 && elen <= max_len) {
                        if (len < elen) len = elen;
                        int32_t pos = (int32_t)(csxx_fuzz_rng(rng) % (uint64_t)(len - elen + 1));
                        int rev = elen > 1 ? (int)(csxx_fuzz_rng(rng) & 1u) : 0;
                        for (int32_t k = 0; k < elen; ++k) {
                            buf[pos + k] = rev ? e->bytes[elen - 1 - k] : e->bytes[k];
                        }
                    }
                }
                break;
            }
            case 4: { // Insert 1..4 bytes
                int32_t add = (int32_t)(csxx_fuzz_rng(rng) % 4u) + 1;
                if (len + add <= max_len) {
                    int32_t pos = len > 0 ? (int32_t)(csxx_fuzz_rng(rng) % (uint64_t)(len + 1)) : 0;
                    memmove(buf + pos + add, buf + pos, (size_t)(len - pos));
                    for (int32_t k = 0; k < add; ++k) {
                        buf[pos + k] = (uint8_t)(csxx_fuzz_rng(rng) & 0xFFu);
                    }
                    len += add;
                }
                break;
            }
            case 5: { // Delete 1..4 bytes
                if (len > 1) {
                    int32_t rem = (int32_t)(csxx_fuzz_rng(rng) % 4u) + 1;
                    if (rem >= len) rem = 1;
                    int32_t pos = (int32_t)(csxx_fuzz_rng(rng) % (uint64_t)(len - rem + 1));
                    memmove(buf + pos, buf + pos + rem, (size_t)(len - pos - rem));
                    len -= rem;
                }
                break;
            }
            case 6: { // Crossover splice with another corpus item
                if (g_fuzz_corpus_len > 1) {
                    const FuzzItem *other = &g_fuzz_corpus[csxx_fuzz_rng(rng) % g_fuzz_corpus_len];
                    if (other->len > 0 && len > 0) {
                        int32_t split_a = (int32_t)(csxx_fuzz_rng(rng) % (uint64_t)len);
                        int32_t split_b = (int32_t)(csxx_fuzz_rng(rng) % (uint64_t)other->len);
                        int32_t tail = other->len - split_b;
                        if (split_a + tail > max_len) tail = max_len - split_a;
                        if (tail > 0) {
                            memcpy(buf + split_a, other->data + split_b, (size_t)tail);
                            len = split_a + tail;
                        }
                    }
                }
                break;
            }
            case 7: { // Uniform random byte replacement
                int32_t pos = (int32_t)(csxx_fuzz_rng(rng) % (uint64_t)len);
                buf[pos] = (uint8_t)(csxx_fuzz_rng(rng) & 0xFFu);
                break;
            }
        }
    }
    return len;
}

static uint32_t csxx_fuzz_run_once(const uint8_t *data, int32_t len, uint32_t *total_edges) {
    uint32_t n = g_fuzz_num_guards;
    memset(g_fuzz_edge_hits, 0, n);
    g_fuzz_active_data = data;
    g_fuzz_active_len = len;
    g_fuzz_in_target = 1;
    int32_t rc = csxx_fuzz_one_input(data, len);
    if (rc != 0) {
        csxx_fuzz_report_crash("non-zero FuzzTarget return value");
    }
    g_fuzz_in_target = 0;

    uint32_t new_features = 0;
    for (uint32_t i = 1; i < n; ++i) {
        uint8_t b = csxx_fuzz_bucket(g_fuzz_edge_hits[i]);
        if (b != 0) {
            uint8_t prev = g_fuzz_best_mask[i];
            if ((b & ~prev) != 0) {
                if (prev == 0) ++(*total_edges);
                g_fuzz_best_mask[i] = (uint8_t)(prev | b);
                ++new_features;
            }
        }
    }
    return new_features;
}

#ifndef _WIN32
static void csxx_fuzz_load_dir(const char *dir_path, int32_t max_len, uint32_t *total_edges) {
    DIR *d = opendir(dir_path);
    if (!d) return;
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (ent->d_name[0] == '.') continue;
        char full[1280];
        snprintf(full, sizeof(full), "%s/%s", dir_path, ent->d_name);
        struct stat st;
        if (stat(full, &st) != 0 || !S_ISREG(st.st_mode)) continue;
        int32_t len = st.st_size > max_len ? max_len : (int32_t)st.st_size;
        uint8_t *buf = (uint8_t *)malloc((size_t)(len > 0 ? len : 1));
        if (!buf) continue;
        FILE *fp = fopen(full, "rb");
        if (fp) {
            size_t rd = len > 0 ? fread(buf, 1, (size_t)len, fp) : 0;
            fclose(fp);
            csxx_fuzz_run_once(buf, (int32_t)rd, total_edges);
            csxx_fuzz_add_corpus(buf, (int32_t)rd, NULL);
        }
        free(buf);
    }
    closedir(d);
}
#endif

int main(int argc, char **argv) {
    (void)argc;
    (void)argv;
    const char *env_runs = getenv("CSXX_FUZZ_RUNS");
    const char *env_max = getenv("CSXX_FUZZ_MAX_LEN");
    const char *env_seed = getenv("CSXX_FUZZ_SEED");
    const char *env_corpus = getenv("CSXX_FUZZ_CORPUS");
    const char *env_artifacts = getenv("CSXX_FUZZ_ARTIFACTS");
    const char *env_repro = getenv("CSXX_FUZZ_REPRO");

    uint64_t max_runs = env_runs ? strtoull(env_runs, NULL, 10) : 10000ULL;
    int32_t max_len = env_max ? (int32_t)strtol(env_max, NULL, 10) : 4096;
    if (max_len < 1) max_len = 1;
    if (max_len > 16 * 1024 * 1024) max_len = 16 * 1024 * 1024;
    uint64_t rng = env_seed ? strtoull(env_seed, NULL, 10) : 0xC588F0225EED1234ULL;
    if (rng == 0) rng = 0x9E3779B97F4A7C15ULL;
    if (env_artifacts && env_artifacts[0]) {
        strncpy(g_fuzz_artifact_dir, env_artifacts, sizeof(g_fuzz_artifact_dir) - 1);
        g_fuzz_artifact_dir[sizeof(g_fuzz_artifact_dir) - 1] = '\0';
    }

    csxx_fuzz_install_signals();
    csxx_fuzz_setup();

    uint32_t total_edges = 0;

    if (env_repro && env_repro[0]) {
        FILE *fp = fopen(env_repro, "rb");
        if (!fp) {
            fprintf(stderr, "csxx fuzz: cannot open reproducer '%s'\n", env_repro);
            return 1;
        }
        fseek(fp, 0, SEEK_END);
        long sz = ftell(fp);
        fseek(fp, 0, SEEK_SET);
        if (sz < 0) sz = 0;
        uint8_t *buf = (uint8_t *)malloc((size_t)(sz > 0 ? sz : 1));
        size_t rd = sz > 0 ? fread(buf, 1, (size_t)sz, fp) : 0;
        fclose(fp);
        csxx_fuzz_run_once(buf, (int32_t)rd, &total_edges);
        free(buf);
        fprintf(stderr, "csxx fuzz: reproducer '%s' (%zu bytes) completed cleanly\n", env_repro, rd);
        return 0;
    }

#ifndef _WIN32
    if (env_corpus && env_corpus[0]) {
        csxx_fuzz_load_dir(env_corpus, max_len, &total_edges);
    }
#endif

    if (g_fuzz_corpus_len == 0) {
        uint8_t empty = 0;
        csxx_fuzz_run_once(&empty, 0, &total_edges);
        csxx_fuzz_add_corpus(&empty, 0, NULL);
        uint8_t zeros[4] = {0, 0, 0, 0};
        if (max_len >= 4) {
            if (csxx_fuzz_run_once(zeros, 4, &total_edges) > 0) {
                csxx_fuzz_add_corpus(zeros, 4, NULL);
            }
        }
    }

    uint8_t *scratch = (uint8_t *)malloc((size_t)max_len);
    if (!scratch) return 1;

    for (uint64_t run = 1; run <= max_runs; ++run) {
        size_t idx = (g_fuzz_corpus_len > 1 && (csxx_fuzz_rng(&rng) & 1u))
            ? (g_fuzz_corpus_len - 1)
            : (size_t)(csxx_fuzz_rng(&rng) % g_fuzz_corpus_len);
        const FuzzItem *base = &g_fuzz_corpus[idx];
        int32_t cur_len = base->len > max_len ? max_len : base->len;
        if (cur_len > 0) memcpy(scratch, base->data, (size_t)cur_len);
        cur_len = csxx_fuzz_mutate(scratch, cur_len, max_len, &rng);
        if (csxx_fuzz_run_once(scratch, cur_len, &total_edges) > 0) {
            csxx_fuzz_add_corpus(scratch, cur_len, env_corpus);
        }
    }

    fprintf(
        stderr,
        "csxx fuzz: completed %llu runs (edges: %u, corpus: %zu, guards: %u)\n",
        (unsigned long long)max_runs,
        total_edges,
        g_fuzz_corpus_len,
        g_fuzz_num_guards > 0 ? g_fuzz_num_guards - 1 : 0
    );

    free(scratch);
    for (size_t i = 0; i < g_fuzz_corpus_len; ++i) {
        free(g_fuzz_corpus[i].data);
    }
    return 0;
}
