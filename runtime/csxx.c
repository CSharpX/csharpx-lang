// CSharpX native runtime. Generated LLVM uses opaque pointers and i32 flags.
// Each native thread owns a non-moving heap and its own exception state.
// Darwin hides CLOCK_MONOTONIC_RAW and SO_NOSIGPIPE in POSIX-only builds.
#if defined(__APPLE__) && !defined(_DARWIN_C_SOURCE)
#define _DARWIN_C_SOURCE 1
#endif
// glibc exposes pthread_cond_clockwait with GNU extensions enabled.
#if defined(__linux__) && !defined(_GNU_SOURCE)
#define _GNU_SOURCE 1
#endif
#if !defined(_WIN32) && !defined(_POSIX_C_SOURCE)
#define _POSIX_C_SOURCE 200809L
#endif
#if defined(_MSC_VER) && !defined(_CRT_SECURE_NO_WARNINGS)
#define _CRT_SECURE_NO_WARNINGS
#endif
#include <ctype.h>
#include <errno.h>
#include <fenv.h>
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
#include <sys/stat.h>
#include <time.h>
#include <fcntl.h>
#ifndef _WIN32
#include <unistd.h>
#if defined(CSXX_TASKS) || defined(CSXX_QUEUE)
#include <pthread.h>
#endif
#endif

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#if defined(CSXX_LISTENER) || defined(CSXX_POSTGRES)
#include <winsock2.h>
#include <ws2tcpip.h>
#endif
#include <windows.h>
#include <shellapi.h>
#include <fcntl.h>
#include <io.h>
#include <wchar.h>
#ifdef _MSC_VER
#pragma comment(lib, "shell32.lib")
#endif
#endif

static _Noreturn void terminate_runtime(void) {
#ifdef CSXX_TASKS
    // A fatal error can occur on a worker, even while the main thread is
    // joining it at exit. Never run the main heap's exit handler from here.
    fflush(stderr);
    _Exit(1);
#else
    exit(1);
#endif
}

_Noreturn void csxx_fail(const char *message) {
    size_t length = strlen(message);
    fputs(message, stderr);
    if (!length || message[length - 1] != '\n') fputc('\n', stderr);
    terminate_runtime();
}

#define FAIL(reason) csxx_fail("CSharpX runtime error: " reason)

#if !defined(CSXX_TASKS) && !defined(CSXX_NATIVE_INPUT) && !defined(CSXX_LISTENER) && !defined(CSXX_HTTP)
#define CSXX_LOCK(stream) ((void)(stream))
#define CSXX_UNLOCK(stream) ((void)(stream))
#elif defined(_WIN32)
#define CSXX_LOCK(stream) _lock_file(stream)
#define CSXX_UNLOCK(stream) _unlock_file(stream)
#else
#define CSXX_LOCK(stream) flockfile(stream)
#define CSXX_UNLOCK(stream) funlockfile(stream)
#endif

// The header is part of each object, including read-only string constants.
// The collector never reads before an object or writes to a literal.
enum { GC_LITERAL, GC_STRING, GC_ARRAY, GC_INSTANCE, GC_TASK, GC_TOKEN, GC_LISTENER,
       GC_STREAM, GC_SHARED, GC_QUEUE, GC_SQLITE, GC_POSTGRES };
typedef struct Object {
    struct Object *next, *pending;
    size_t size;
    uint16_t kind, marked;
    uint32_t identity;
} Object;

typedef struct {
    Object object;
    int32_t length;
    // A vector needs no row count. Only the backing array owns pool state.
    union { int32_t rows; int32_t pool_state; };
    int64_t stride;
    const int64_t *layout; // Count followed by byte offsets of managed fields.
    int32_t columns, rank;
#ifdef CSXX_TASKS
    // A remote handle retains only this allocation's untraced scalar data.
    // Mark bits, GC links and object lists are always private to one heap.
    void *storage;
    atomic_size_t owners;
#endif
    _Alignas(max_align_t) unsigned char data[];
} Array;

// Class fields have the same layout as the LLVM struct for the class body.
// The supported scalar and reference types require at most 8-byte alignment.
typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    _Alignas(int64_t) unsigned char data[];
} Instance;

typedef struct {
    Object object;
    int32_t bytes, units;
    char data[]; // UTF-8, including possible embedded NULs and a trailing sentinel
} Text;

typedef struct Frame {
    const struct Frame *parent;
    size_t count;
    void *roots[];
} Frame;

_Static_assert(offsetof(Array, pool_state) == 36, "LLVM array pool state ABI mismatch");
_Static_assert(offsetof(Array, length) == 32, "LLVM array length ABI mismatch");
#ifndef CSXX_TASKS
_Static_assert(offsetof(Array, data) == 64, "LLVM scalar array ABI mismatch");
#else
_Static_assert(offsetof(Array, storage) == 64, "LLVM array storage ABI mismatch");
_Static_assert(offsetof(Array, data) == 80, "LLVM worker array ABI mismatch");
#endif
_Static_assert(offsetof(Text, data) == 40, "LLVM text literal ABI mismatch");
_Static_assert(offsetof(Instance, class_tag) == 40, "LLVM class tag ABI mismatch");
_Static_assert(offsetof(Instance, data) == 48, "LLVM instance ABI mismatch");
_Static_assert(offsetof(Frame, roots) == 16, "LLVM root frame ABI mismatch");

static _Thread_local Object *heap, *pending;
static const size_t min_interval = 1024 * 1024;
// Pause feedback belongs to a logical heap, even if it changes workers.
// Zero target preserves the original allocation policy and clock-free path.
static uint64_t pause_target_ns;
static _Thread_local size_t gc_budget;

static size_t tune_interval(size_t budget, uint64_t pause_ns, uint64_t target_ns) {
    const size_t floor = 64 * 1024;
    if (!target_ns) return budget;
    if (pause_ns > target_ns) return budget / 2 < floor ? floor : budget / 2;
    if (pause_ns < target_ns / 2) return budget > min_interval / 2 ? min_interval : budget * 2;
    return budget;
}

static size_t gc_threshold(size_t live, size_t budget) {
    // A large retained graph must buy at least its own size of allocation
    // between normal polls. Avoid repeatedly tracing a mostly live heap.
    size_t interval = live > budget ? live : budget;
    return interval > SIZE_MAX - live ? SIZE_MAX : live + interval;
}
static _Thread_local size_t threshold, bytes, peak, collections, reclaimed;
static _Thread_local int stress, stats;
static size_t task_reuse_limit, task_array_limit;
#ifdef CSXX_TASKS
static int trim_on_wait;
#endif
_Thread_local int32_t csxx_gc_due;
_Thread_local void *csxx_pending;

// Single-threaded builds may cache these TLS addresses. The cells themselves
// remain mutable, including after a native call or a collection.
void *csxx_due_slot(void) { return &csxx_gc_due; }
void *csxx_pending_slot(void) { return &csxx_pending; }

// A heap has one writer. Its counters follow the task across suspensions.
// Only event output, ID assignment and final aggregation share a lock.
typedef struct {
    size_t allocated_bytes, alloc_count, reused_bytes, retained_bytes;
    size_t reclaimed_bytes, disposed_bytes, transferred_in, transferred_out;
    size_t collections, roots_scanned;
    uint64_t pause_ns, safepoint_wait_ns;
} GcCounts;

typedef struct {
    GcCounts counts;
    size_t id;
    size_t trimmed_bytes;
    uint64_t requested_ns;
#ifdef CSXX_FILES
    // Only profiled operations pay for timing. No paths or payloads.
    const char *io_kind;
    uint64_t submitted_ns, started_ns, completed_ns, resumed_ns;
    int canceled_in_queue;
#endif
} GcProfile;

static _Thread_local GcProfile *profile;
static GcProfile main_profile;
static GcCounts profile_totals;
static FILE *profile_log;
static size_t profile_heaps;
static int profile_has_event, profile_summary;

// Each bound is inclusive. Count every collection, even when the clock
// reads zero or a task waited longer than the largest finite time band.
static const uint64_t duration_bounds[] = {
    0, 100, 250, 500, 1000, 2500, 5000, 10000, 25000, 50000, 100000,
    250000, 500000, 1000000, 2500000, 5000000, 10000000, 25000000,
    50000000, 100000000, 250000000, 500000000, 1000000000, UINT64_MAX
};
enum { DURATION_BINS = sizeof duration_bounds / sizeof duration_bounds[0] };
typedef struct {
    size_t counts[DURATION_BINS];
    uint64_t max;
} DurationHistogram;

static struct {
    DurationHistogram pauses, waits;
    size_t max_heap, max_live, max_retained, max_task_retained, max_task_arrays, trimmed;
} summary;

static void record_duration(DurationHistogram *histogram, uint64_t ns) {
    size_t i = 0;
    while (ns > duration_bounds[i]) ++i;
    ++histogram->counts[i];
    if (ns > histogram->max) histogram->max = ns;
}

static void write_histogram(const char *name, const DurationHistogram *histogram) {
    fprintf(profile_log, ",\"%s\":{\"upper_bounds\":[", name);
    for (size_t i = 0; i < DURATION_BINS; ++i)
        fprintf(profile_log, "%s%" PRIu64, i ? "," : "", duration_bounds[i]);
    fputs("],\"counts\":[", profile_log);
    for (size_t i = 0; i < DURATION_BINS; ++i)
        fprintf(profile_log, "%s%zu", i ? "," : "", histogram->counts[i]);
    fprintf(profile_log, "],\"max\":%" PRIu64 "}", histogram->max);
}

#ifdef CSXX_SQLITE
static void write_sql_summary(void);
static int sql_tail_enabled;
static void write_sql_tail(void);
#endif

static uint64_t profile_now(void) {
#ifdef _WIN32
    LARGE_INTEGER ticks, frequency;
    if (!QueryPerformanceFrequency(&frequency) || !QueryPerformanceCounter(&ticks))
        FAIL("cannot read monotonic clock");
    uint64_t hz = (uint64_t)frequency.QuadPart;
    uint64_t t = (uint64_t)ticks.QuadPart;
    return t / hz * 1000000000u + (t % hz) * 1000000000u / hz;
#else
    struct timespec now;
#ifdef __APPLE__
    // Include sleep without clock adjustments. Match the StoreApi trace driver.
    const clockid_t clock_id = CLOCK_MONOTONIC_RAW;
#else
    const clockid_t clock_id = CLOCK_MONOTONIC;
#endif
    if (clock_gettime(clock_id, &now)) FAIL("cannot read monotonic clock");
    return (uint64_t)now.tv_sec * 1000000000u + (uint64_t)now.tv_nsec;
#endif
}

// Stopwatch ticks are normalized to nanoseconds on every native target.
int64_t csxx_timestamp(void) {
    return (int64_t)profile_now();
}

static void profile_start(void) {
    // A stale path must never overwrite a previous run or an application file.
#ifdef _WIN32
    // The CRT's narrow main() environment can lose Unicode path characters.
    DWORD capacity = GetEnvironmentVariableW(L"CSXX_GC_PROFILE", NULL, 0);
    if (capacity <= 1) return;
#else
    const char *path = getenv("CSXX_GC_PROFILE");
    if (!path || !*path) return;
#endif
    const char *mode = getenv("CSXX_GC_PROFILE_MODE");
    int bounded = mode && !strcmp(mode, "summary");
    if (mode && !bounded && strcmp(mode, "events"))
        FAIL("CSXX_GC_PROFILE_MODE must be events or summary");
#ifdef _WIN32
    wchar_t *path = malloc((size_t)capacity * sizeof *path);
    DWORD len = path ? GetEnvironmentVariableW(L"CSXX_GC_PROFILE", path, capacity) : 0;
    if (len && len < capacity) {
        int fd = _wopen(path, _O_WRONLY | _O_CREAT | _O_EXCL | _O_BINARY | _O_NOINHERIT,
                        _S_IREAD | _S_IWRITE);
        if (fd >= 0 && !(profile_log = _fdopen(fd, "wb"))) _close(fd);
    }
    free(path);
#else
    int fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
    if (fd >= 0 && !(profile_log = fdopen(fd, "wb"))) close(fd);
#endif
    if (!profile_log) {
        fputs("CSharpX GC: cannot create CSXX_GC_PROFILE (use a new file)\n", stderr);
        return;
    }
    profile = &main_profile;
    profile_heaps = 1;
    profile_summary = bounded;
    fprintf(profile_log, "{\"schema\":%d,\"object_header_bytes\":%zu,\"events\":[",
            bounded ? 2 : 1, sizeof(Object));
}

static void profile_event(const char *type, size_t id) {
    fprintf(profile_log, "%s\n{\"type\":\"%s\",\"heap_id\":%zu,",
            profile_has_event ? "," : "", type, id);
    profile_has_event = 1;
}

static void profile_counts(const GcCounts *c) {
    fprintf(profile_log,
            "\"allocated_bytes\":%zu,\"alloc_count\":%zu,\"payload_bytes\":%zu,"
            "\"fresh_bytes\":%zu,\"reused_bytes\":%zu,\"retained_bytes\":%zu,"
            "\"reclaimed_bytes\":%zu,\"disposed_bytes\":%zu,"
            "\"transferred_in\":%zu,\"transferred_out\":%zu,"
            "\"collections\":%zu,\"roots_scanned\":%zu,"
            "\"pause_ns\":%" PRIu64 ",\"safepoint_wait_ns\":%" PRIu64 "}",
            c->allocated_bytes, c->alloc_count, c->allocated_bytes - c->alloc_count * sizeof(Object),
            c->allocated_bytes - c->reused_bytes, c->reused_bytes, c->retained_bytes,
            c->reclaimed_bytes, c->disposed_bytes, c->transferred_in, c->transferred_out,
            c->collections, c->roots_scanned, c->pause_ns, c->safepoint_wait_ns);
}

static void profile_heap_event(const GcProfile *p, size_t high) {
    profile_event("heap", p->id);
#ifdef CSXX_FILES
    if (p->io_kind) {
        fprintf(profile_log, "\"io\":{\"kind\":\"%s\",\"submitted_ns\":%" PRIu64
                ",\"started_ns\":%" PRIu64 ",\"completed_ns\":%" PRIu64
                ",\"canceled_in_queue\":%s,\"resumed_ns\":", p->io_kind,
                p->submitted_ns, p->started_ns, p->completed_ns,
                p->canceled_in_queue ? "true" : "false");
        if (p->resumed_ns) fprintf(profile_log, "%" PRIu64, p->resumed_ns);
        else fputs("null", profile_log);
        fputs("},", profile_log);
    }
#endif
    fprintf(profile_log, "\"peak_bytes\":%zu,", high);
    profile_counts(&p->counts);
}

static void profile_finish(GcProfile *p, size_t high, size_t live) {
    GcCounts *c = &p->counts;
    c->disposed_bytes = live - c->transferred_out;
    CSXX_LOCK(profile_log);
    if (profile_summary) {
        if (high > summary.max_heap) summary.max_heap = high;
        summary.trimmed += p->trimmed_bytes;
    } else profile_heap_event(p, high);
    GcCounts *sum = &profile_totals;
    sum->allocated_bytes += c->allocated_bytes;
    sum->alloc_count += c->alloc_count;
    sum->reused_bytes += c->reused_bytes;
    sum->retained_bytes += c->retained_bytes;
    sum->reclaimed_bytes += c->reclaimed_bytes;
    sum->disposed_bytes += c->disposed_bytes;
    sum->transferred_in += c->transferred_in;
    sum->transferred_out += c->transferred_out;
    sum->collections += c->collections;
    sum->roots_scanned += c->roots_scanned;
    sum->pause_ns += c->pause_ns;
    sum->safepoint_wait_ns += c->safepoint_wait_ns;
    CSXX_UNLOCK(profile_log);
}

static void profile_collection(uint64_t start, uint64_t pause, size_t slots,
                               size_t retained, size_t arrays) {
    uint64_t request = profile->requested_ns;
    uint64_t wait = start > request && request ? start - request : 0;
    profile->requested_ns = 0;
    GcCounts *c = &profile->counts;
    size_t freed = reclaimed - c->reclaimed_bytes;
    c->reclaimed_bytes = reclaimed;
    c->collections++;
    c->roots_scanned += slots;
    c->pause_ns += pause;
    c->safepoint_wait_ns += wait;
    CSXX_LOCK(profile_log);
    if (profile_summary) {
        retained += arrays;
        if (arrays > summary.max_task_arrays) summary.max_task_arrays = arrays;
        record_duration(&summary.pauses, pause);
        record_duration(&summary.waits, wait);
        if (bytes > summary.max_live) summary.max_live = bytes;
        // Free lists only grow while sweeping. Sample once after each sweep.
        if (retained > summary.max_retained) summary.max_retained = retained;
        if (profile != &main_profile && retained > summary.max_task_retained)
            summary.max_task_retained = retained;
    } else {
        profile_event("collection", profile->id);
        fprintf(profile_log,
                "\"live_after_gc\":%zu,\"reclaimed_bytes\":%zu,\"roots_scanned\":%zu,"
                "\"pause_ns\":%" PRIu64 ",\"safepoint_wait_ns\":%" PRIu64,
                bytes, freed, slots, pause, wait);
        if (pause_target_ns)
            fprintf(profile_log, ",\"next_budget_bytes\":%zu,\"next_threshold_bytes\":%zu",
                    gc_budget, threshold);
        if (task_array_limit)
            fprintf(profile_log, ",\"task_array_retained_bytes\":%zu", arrays);
        fputc('}', profile_log);
    }
    CSXX_UNLOCK(profile_log);
}

static void request_gc(void) {
    if (profile && !csxx_gc_due) profile->requested_ns = profile_now();
    csxx_gc_due = 1;
}

#ifdef CSXX_TASKS
// Account for work held outside the allocating heap. A suspended job
// carries this counter with its other private collector state.
static _Thread_local size_t task_pressure;
static _Thread_local uint64_t seen_large_result;
static _Atomic uint64_t large_result_epoch;

// Identity hashes move with their objects. Reserve small blocks per OS
// thread so unrelated workers do not serialize every object allocation.
static _Atomic uint32_t next_identity;
static uint32_t identity_hash(void) {
    static _Thread_local uint32_t current, remaining;
    if (!remaining) {
        remaining = 64;
        current = atomic_fetch_add_explicit(&next_identity, remaining, memory_order_relaxed);
    }
    --remaining;
    return ++current;
}
static void mark_task(Object *object);
static Object *discard_task(Object *object, Object *next);
static void release_token(Object *object);
static void release_shared(Object *object);
static Array *array_storage(Array *a) {
    return a && a->storage ? a->storage : a;
}
int32_t csxx_array_equal(void *a, void *b) {
    return array_storage(a) == array_storage(b);
}
static void shutdown_tasks(void);
#else
static uint32_t next_identity;
static uint32_t identity_hash(void) { return ++next_identity; }
static Array *array_storage(Array *a) { return a; }
#endif
#ifdef CSXX_LISTENER
static void listener_release(void *handle);
#endif
#ifdef CSXX_STREAMS
static void release_stream(Object *object);
#endif
#ifdef CSXX_SQLITE
void csxx_sqlite_close(void *handle);
#endif
#ifdef CSXX_POSTGRES
static void postgres_discard(void *handle);
int32_t csxx_postgres_clear_pool(void);
#endif
#ifdef CSXX_QUEUE
static void release_queue(Object *object);
#endif

// Returning an array closes it to new loans. Existing spans and GC roots
// still point at the same bytes. Only the final heap/proxy release can place
// the backing allocation on a free list. Size limits include Array headers.
enum { POOL_RENTED = 1, POOL_RETURNED, POOL_CLEAR };
enum { POOL_MIN = 16, POOL_MAX = 1024 * 1024, POOL_LIMIT = 4 * POOL_MAX,
       POOL_BUCKETS = 17, POOL_PER_BUCKET = 8 };
static struct {
    unsigned char lock;
    int enabled;
    Object *heads[POOL_BUCKETS];
    int counts[POOL_BUCKETS];
    size_t retained;
    // Profile totals span heaps. The last proxy may retire an array on a
    // different thread from the one that requested the return.
    size_t rents, returns, hits, hit_bytes, insertions, peak_retained;
} byte_pool;

static int pool_state(Array *array) {
    return array->rank == 1 ? __atomic_load_n(&array->pool_state, __ATOMIC_ACQUIRE) : 0;
}

static void lock_byte_pool(void) {
    while (__atomic_test_and_set(&byte_pool.lock, __ATOMIC_ACQUIRE)) {}
}

static void unlock_byte_pool(void) {
    __atomic_clear(&byte_pool.lock, __ATOMIC_RELEASE);
}

static int pool_bucket(int32_t capacity) {
    int i = 0;
    while (capacity > POOL_MIN) {
        capacity >>= 1;
        i++;
    }
    return i;
}

static Object *take_buffer(int32_t capacity) {
    if (!byte_pool.enabled || !capacity || capacity > POOL_MAX) return NULL;
    int i = pool_bucket(capacity);
    lock_byte_pool();
    Object *object = byte_pool.heads[i];
    if (object) {
        byte_pool.heads[i] = object->next;
        byte_pool.counts[i]--;
        byte_pool.retained -= object->size;
        if (profile_log) {
            byte_pool.hits++;
            byte_pool.hit_bytes += object->size;
        }
    }
    unlock_byte_pool();
    return object;
}

static void release_array(Array *array) {
    int state = pool_state(array);
    if (state == POOL_CLEAR) memset(array->data, 0, (size_t)array->length);
    if ((state == POOL_RETURNED || state == POOL_CLEAR) && byte_pool.enabled &&
        array->length > 0 && array->length <= POOL_MAX) {
        int i = pool_bucket(array->length);
        Object *object = &array->object;
        lock_byte_pool();
        if (byte_pool.counts[i] < POOL_PER_BUCKET &&
            object->size <= POOL_LIMIT - byte_pool.retained) {
            object->next = byte_pool.heads[i];
            byte_pool.heads[i] = object;
            byte_pool.counts[i]++;
            byte_pool.retained += object->size;
            if (profile_log) {
                byte_pool.insertions++;
                if (byte_pool.peak_retained < byte_pool.retained)
                    byte_pool.peak_retained = byte_pool.retained;
            }
            unlock_byte_pool();
            return;
        }
        unlock_byte_pool();
    }
    free(array);
}

// Only called once all workers have joined.
static void drain_byte_pool(void) {
    for (int i = 0; i < POOL_BUCKETS; ++i) {
        Object *item = byte_pool.heads[i];
        while (item) {
            Object *next = item->next;
            free(item);
            item = next;
        }
    }
    memset(&byte_pool, 0, sizeof byte_pool);
}

static void dispose_objects(Object *list) {
    while (list) {
        Object *object = list;
        list = list->next;
#ifdef CSXX_QUEUE
        if (object->kind == GC_QUEUE) release_queue(object);
#endif
#ifdef CSXX_SQLITE
        if (object->kind == GC_SQLITE) csxx_sqlite_close(object);
#endif
#ifdef CSXX_POSTGRES
        if (object->kind == GC_POSTGRES) {
            postgres_discard(object);
            continue;
        }
#endif
#ifdef CSXX_TASKS
        if (object->kind == GC_TASK) list = discard_task(object, list);
        if (object->kind == GC_TOKEN) release_token(object);
        if (object->kind == GC_SHARED) release_shared(object);
#endif
        if (object->kind == GC_ARRAY) {
            Array *storage = array_storage((Array *)object);
#ifdef CSXX_TASKS
            if ((void *)storage != (void *)object) free(object);
            if (atomic_fetch_sub_explicit(&storage->owners, 1, memory_order_acq_rel) != 1)
                continue;
#endif
            release_array(storage);
            continue;
        }
#ifdef CSXX_LISTENER
        if (object->kind == GC_LISTENER) listener_release(object);
#endif
#ifdef CSXX_STREAMS
        if (object->kind == GC_STREAM) {
            release_stream(object);
            continue;
        }
#endif
        free(object);
    }
}

// Reuse exact sizes including headers. A worker can opt in during a single
// run of one job. No free list may follow a suspended job or its OS thread.
enum { MAX_REUSE = 128 };
#ifdef CSXX_TASKS
enum { MAX_TASK_ARRAY = 1024, TASK_ARRAY_SLOTS = (MAX_TASK_ARRAY - MAX_REUSE) / 8 };

// Bin zero is never populated. No rounding or cross-size reuse.
static size_t task_array_slot(size_t size) {
    return size > MAX_REUSE && size <= MAX_TASK_ARRAY && !(size % 8)
        ? (size - MAX_REUSE) / 8 : 0;
}

static int task_array_fits(size_t size, size_t retained, size_t limit) {
    return retained <= limit && size <= limit - retained;
}

// Small caches benefit from smaller sweeps, but only when the caller
// opted into feedback. Keep the existing lower bound and live-heap floor.
static size_t task_array_budget(size_t budget, size_t limit, uint64_t target_ns) {
    if (!limit || !target_ns) return budget;
    if (limit < 65536) limit = 65536;
    return budget > limit ? limit : budget;
}
#endif
static _Thread_local struct {
    Object *heads[MAX_REUSE + 1];
    size_t retained, limit;
    int enabled;
#ifdef CSXX_TASKS
    Object *arrays[TASK_ARRAY_SLOTS + 1];
    size_t array_retained, array_limit;
#endif
} reuse;

// Lists stay thread-local. Only byte credits are shared, so these atomics
// do not publish or synchronize object pointers. The default fast path
// bypasses all shared accounting unless summary profiling is enabled.
static struct {
    size_t limit;
    int tracked;
    atomic_size_t held, peak, denied;
} process_reuse;

static int reserve_reuse(size_t size) {
    if (!process_reuse.tracked) return 1;
    size_t held = atomic_load_explicit(&process_reuse.held, memory_order_relaxed);
    do {
        if (size > process_reuse.limit - held) {
            if (profile_summary)
                atomic_fetch_add_explicit(&process_reuse.denied, size, memory_order_relaxed);
            return 0;
        }
    } while (!atomic_compare_exchange_weak_explicit(&process_reuse.held, &held, held + size,
                                                     memory_order_relaxed, memory_order_relaxed));
    if (profile_summary) {
        size_t high = atomic_load_explicit(&process_reuse.peak, memory_order_relaxed);
        while (high < held + size &&
               !atomic_compare_exchange_weak_explicit(&process_reuse.peak, &high, held + size,
                                                       memory_order_relaxed, memory_order_relaxed)) {}
    }
    return 1;
}

static void refund_reuse(size_t size) {
    if (process_reuse.tracked &&
        atomic_fetch_sub_explicit(&process_reuse.held, size, memory_order_relaxed) < size)
        FAIL("unbalanced GC reuse reservation");
}

static void trim_reuse(int during_execution) {
#ifdef CSXX_TASKS
    if (reuse.array_retained) {
        if (during_execution && profile_summary) profile->trimmed_bytes += reuse.array_retained;
        for (int i = 1; i <= TASK_ARRAY_SLOTS; ++i) {
            dispose_objects(reuse.arrays[i]);
            reuse.arrays[i] = NULL;
        }
        refund_reuse(reuse.array_retained);
        reuse.array_retained = 0;
    }
#endif
    if (!reuse.retained) return;
    if (during_execution && profile_summary) profile->trimmed_bytes += reuse.retained;
    for (int i = 0; i <= MAX_REUSE; ++i) {
        dispose_objects(reuse.heads[i]);
        reuse.heads[i] = NULL;
    }
    // Return credit only after releasing all the cached objects.
    refund_reuse(reuse.retained);
    reuse.retained = 0;
}

enum { ZEROED, COPYING_TEXT, RENT_BUFFER, SCALAR_VECTOR };
static Object *new_object(size_t size, uint16_t kind, int mode) {
    Object *buffer = mode == RENT_BUFFER ? take_buffer((int32_t)(size - sizeof(Array))) : NULL;
    Object **list = NULL;
    size_t *retained = &reuse.retained;
    if (!buffer && size <= MAX_REUSE && kind <= GC_INSTANCE) list = &reuse.heads[size];
#ifdef CSXX_TASKS
    else if (mode == SCALAR_VECTOR && reuse.array_retained) {
        list = &reuse.arrays[task_array_slot(size)];
        retained = &reuse.array_retained;
    }
#endif
    Object *cached = list ? *list : NULL;
    // The stream lives from initial heap setup until all workers have joined.
    // Avoid a thread-local profile lookup in the usual uninstrumented path.
    if (profile_log) {
        profile->counts.allocated_bytes += size;
        ++profile->counts.alloc_count;
        if (cached || buffer) profile->counts.reused_bytes += size;
    }
    if (buffer) {
        memset(buffer, 0, sizeof(Array));
        return buffer;
    }
    if (cached) {
        Object *object = cached;
        *list = object->next;
        *retained -= size;
        refund_reuse(size);
        // Only copy_text writes the full payload before the next safepoint.
        // It appends the NUL itself. All other objects start fully zeroed.
        if (mode == COPYING_TEXT) memset(object, 0, sizeof(Text));
        else memset(object, 0, size);
        return object;
    }
    return calloc(1, size);
}

static int reusable_array(Array *array) {
    // Only the unshared owner can take an array out of circulation.
    // Proxies and rented storage must follow their regular release path.
    if (pool_state(array)) return 0;
#ifdef CSXX_TASKS
    return !array->storage &&
        atomic_load_explicit(&array->owners, memory_order_acquire) == 1;
#else
    return 1;
#endif
}

static int scalar_vector(int64_t width, const int64_t *layout) {
    return !layout && (width == 1 || width == 4 || width == 8);
}

static void reclaim(Object *object) {
    size_t size = object->size;
#ifdef CSXX_TASKS
    if (reuse.array_limit && reuse.enabled && object->kind == GC_ARRAY) {
        Array *array = (Array *)object;
        size_t slot = task_array_slot(size);
        if (slot && task_array_fits(size, reuse.array_retained, reuse.array_limit)
                && array->rank == 1 && scalar_vector(array->stride, array->layout)
                && reusable_array(array) && reserve_reuse(size)) {
            object->next = reuse.arrays[slot];
            reuse.arrays[slot] = object;
            reuse.array_retained += size;
            return;
        }
    }
#endif
    // Skip ownership probes when the cache is disabled, full or too small.
    if (size <= MAX_REUSE && object->kind <= GC_INSTANCE && reuse.enabled &&
        size <= reuse.limit - reuse.retained &&
        (object->kind != GC_ARRAY || reusable_array((Array *)object)) &&
        reserve_reuse(size)) {
        object->next = reuse.heads[size];
        reuse.heads[size] = object;
        reuse.retained += size;
    } else {
        object->next = NULL;
        dispose_objects(object);
    }
}

static void release_heap(void) {
    if (stats) {
        fprintf(stderr, "CSharpX GC: collections=%zu reclaimed_bytes=%zu peak_bytes=%zu heap_bytes=%zu\n",
                collections, reclaimed, peak, bytes);
    }
    if (profile) {
        profile->counts.retained_bytes = reuse.retained;
        profile_finish(profile, peak, bytes);
    }
    dispose_objects(heap);
    heap = NULL;
    bytes = 0;
    // Final disposal is separate from trims during execution.
    trim_reuse(0);
#ifdef CSXX_TASKS
    shutdown_tasks();
#endif
#ifdef CSXX_POSTGRES
    csxx_postgres_clear_pool();
#endif
#ifdef CSXX_SQLITE
    if (sql_tail_enabled) write_sql_tail();
#endif
    if (profile_log) {
        fprintf(profile_log, "\n],\"heap_count\":%zu,\"totals\":{", profile_heaps);
        profile_counts(&profile_totals);
        if (task_array_limit)
            fprintf(profile_log, ",\"task_array_reuse_limit_bytes\":%zu", task_array_limit);
        if (profile_summary) {
            if (task_array_limit)
                fprintf(profile_log, ",\"max_task_array_retained_bytes\":%zu", summary.max_task_arrays);
            fprintf(profile_log, ",\"max_heap_bytes\":%zu,\"max_live_after_gc\":%zu,"
                    "\"max_retained_bytes\":%zu,\"max_task_retained_bytes\":%zu,"
                    "\"trimmed_bytes\":%zu,\"reuse_limit_bytes\":%zu,"
                    "\"task_reuse_limit_bytes\":%zu",
                    summary.max_heap, summary.max_live, summary.max_retained,
                    summary.max_task_retained, summary.trimmed, reuse.limit, task_reuse_limit);
            fputs(",\"process_reuse_limit_bytes\":", profile_log);
            if (process_reuse.limit == SIZE_MAX) fputs("null", profile_log);
            else fprintf(profile_log, "%zu", process_reuse.limit);
            fprintf(profile_log, ",\"peak_process_retained_bytes\":%zu,"
                    "\"final_process_retained_bytes\":%zu,\"process_reuse_denied_bytes\":%zu",
                    atomic_load(&process_reuse.peak), atomic_load(&process_reuse.held),
                    atomic_load(&process_reuse.denied));
            write_histogram("pause_ns", &summary.pauses);
            write_histogram("safepoint_wait_ns", &summary.waits);
#ifdef CSXX_SQLITE
            write_sql_summary();
#endif
        }
        fprintf(profile_log, ",\"byte_pool\":{\"rent_count\":%zu,\"return_count\":%zu,"
                "\"hit_count\":%zu,\"hit_bytes\":%zu,\"cached_count\":%zu,"
                "\"retained_bytes\":%zu,\"peak_retained_bytes\":%zu}}\n",
                byte_pool.rents, byte_pool.returns, byte_pool.hits, byte_pool.hit_bytes,
                byte_pool.insertions, byte_pool.retained, byte_pool.peak_retained);
        int failed = ferror(profile_log);
        if (fclose(profile_log) || failed) fputs("CSharpX GC: profile write failed\n", stderr);
        profile_log = NULL;
        profile = NULL;
    }
    drain_byte_pool();
}

static int pool_setting(const char *name, int fallback, int min, int max) {
    const char *value = getenv(name);
    if (!value) return fallback;
    int limit = 0;
    if (*value) {
        while (*value >= '0' && *value <= '9') {
            // All limits fit within 16,777,216. Check after every digit so
            // arbitrarily long configuration strings cannot overflow.
            limit = limit * 10 + (*value++ - '0');
            if (limit > max) break;
        }
        if (!*value && limit >= min && limit <= max) return limit;
    }
    char message[128];
    snprintf(message, sizeof message, "CSharpX runtime error: %s must be between %d and %d",
             name, min, max);
    csxx_fail(message);
}

static int enabled(const char *name) {
    const char *value = getenv(name);
    return value && strcmp(value, "1") == 0;
}

// Allocation requests a collection. Only compiler-inserted safepoints run one.
static void *allocate_storage(size_t size, uint16_t kind, int mode) {
    if (!threshold) {
        reuse.limit = pool_setting("CSXX_GC_REUSE_BYTES", min_interval, 0, min_interval);
        task_reuse_limit = pool_setting("CSXX_GC_TASK_REUSE_BYTES", 0, 0, 65536);
        task_array_limit = pool_setting("CSXX_GC_TASK_ARRAY_REUSE_BYTES", 0, 0, 1048576);
        int cap = pool_setting("CSXX_GC_PROCESS_REUSE_BYTES", -1, 0, 16 * 1024 * 1024);
#ifdef CSXX_TASKS
        trim_on_wait = pool_setting("CSXX_GC_TRIM_ON_WAIT", 0, 0, 1);
#endif
        if (atexit(release_heap) != 0) FAIL("cannot register runtime cleanup");
        gc_budget = threshold = min_interval;
        pause_target_ns = (uint64_t)pool_setting("CSXX_GC_TARGET_US", 0, 0, 1000000) * 1000;
        stress = enabled("CSXX_GC_STRESS");
        stats = enabled("CSXX_GC_STATS");
#ifdef CSXX_SQLITE
        sql_tail_enabled = enabled("CSXX_SQLITE_TAIL");
#endif
        profile_start();
        // Stress mode frees every dead allocation so memory checkers can
        // diagnose references that should have been kept in a root frame.
        if (stress) reuse.limit = task_reuse_limit = task_array_limit = 0;
        process_reuse.limit = stress ? 0 : (size_t)cap;
        process_reuse.tracked = cap >= 0 || profile_summary;
        reuse.enabled = reuse.limit != 0;
        // A worker may release proxies after detaching its thread-local heap.
        byte_pool.enabled = !stress;
    }
    if (size > SIZE_MAX - bytes) FAIL("allocation too large");
    Object *object = new_object(size, kind, mode);
    if (!object) FAIL("out of memory");
    object->next = heap;
    object->size = size;
    object->kind = kind;
    if (kind != GC_STRING && kind != GC_LITERAL) object->identity = identity_hash();
    heap = object;
    bytes += size;
    if (bytes > peak) peak = bytes;
    if (stress || bytes >= threshold) request_gc();
    return object;
}

static void *allocate(size_t size, uint16_t kind) {
    return allocate_storage(size, kind, ZEROED);
}

#ifdef CSXX_CHANNELS
static void mark_channel_completion(Object *object);
#endif

static void mark(Object *object) {
    if (!object || object->kind == GC_LITERAL || object->marked) return;
    object->marked = 1;
#ifdef CSXX_CHANNELS
    // The reader can cache a local Completion task. A Task enters the
    // iterative worklist below, so this edge cannot recurse further.
    if (object->kind == GC_QUEUE) mark_channel_completion(object);
#endif
    if (object->kind == GC_TASK ||
        (object->kind == GC_ARRAY && ((Array *)object)->layout) ||
        (object->kind == GC_INSTANCE && ((Instance *)object)->layout)) {
        object->pending = pending;
        pending = object;
    }
}

static void mark_fields(const unsigned char *data, const int64_t *layout) {
    for (int64_t field = 1; field <= layout[0]; ++field) {
        Object *child;
        memcpy(&child, data + layout[field], sizeof child);
        mark(child);
    }
}

// Return the last survivor for O(1) attachment to a caller's heap.
static Object *collect_heap(const Frame *frame) {
    int feedback = pause_target_ns && !stress;
    uint64_t start = profile || feedback ? profile_now() : 0;
    size_t slots = 0;
    Object *last = NULL;
#ifdef CSXX_TASKS
    seen_large_result = atomic_load_explicit(&large_result_epoch, memory_order_relaxed);
#endif
    mark(csxx_pending);
    for (; frame; frame = frame->parent) {
        slots += frame->count;
        for (size_t i = 0; i < frame->count; ++i) mark(frame->roots[i]);
    }
    // An intrusive worklist handles cycles, deep graphs and low-memory
    // collections without allocating or recursing on the native stack.
    while (pending) {
        Object *object = pending;
        pending = pending->pending;
#ifdef CSXX_TASKS
        if (object->kind == GC_TASK) {
            mark_task(object);
            continue;
        }
#endif
        if (object->kind == GC_INSTANCE) {
            Instance *instance = (Instance *)object;
            mark_fields(instance->data, instance->layout);
            continue;
        }
        Array *array = (Array *)object;
        const unsigned char *row = array->data;
        if (array->stride == sizeof(Object *) && array->layout[0] == 1 && !array->layout[1]) {
            // Task, string and object vectors all have this layout.
            for (int32_t i = 0; i < array->length; ++i, row += sizeof(Object *)) {
                Object *element;
                memcpy(&element, row, sizeof element);
                mark(element);
            }
            continue;
        }
        for (int32_t i = 0; i < array->length; ++i, row += array->stride) {
            mark_fields(row, array->layout);
        }
    }
    Object **link = &heap;
    while (*link) {
        Object *object = *link;
        if (object->marked) {
            object->marked = 0;
            last = object;
            link = &object->next;
        } else {
            *link = object->next;
            bytes -= object->size;
            reclaimed += object->size;
            reclaim(object);
        }
    }
    size_t arrays = 0;
#ifdef CSXX_TASKS
    // The final task pause includes releasing its remaining vector cache.
    // Other trims happen at synchronization or suspension boundaries.
    if (!reuse.enabled && reuse.array_retained) trim_reuse(1);
    arrays = reuse.array_retained;
#endif
    ++collections;
    uint64_t end = profile || feedback ? profile_now() : 0;
    uint64_t pause = start && end > start ? end - start : 0;
    if (feedback && pause) {
        gc_budget = tune_interval(gc_budget, pause, pause_target_ns);
#ifdef CSXX_TASKS
        gc_budget = task_array_budget(gc_budget, reuse.array_limit, pause_target_ns);
#endif
    }
    threshold = gc_threshold(bytes, gc_budget);
    csxx_gc_due = 0;
#ifdef CSXX_TASKS
    task_pressure = 0;
#endif
    if (profile) profile_collection(start, pause, slots, reuse.retained, arrays);
    return last;
}

void csxx_gc_collect(const Frame *frame) {
    collect_heap(frame);
}

void *csxx_object(int64_t size, const int64_t *layout, uint64_t class_tag) {
    if (size <= 0 || (uint64_t)size > SIZE_MAX - sizeof(Instance)) FAIL("invalid object size");
    Instance *instance = allocate(sizeof(Instance) + (size_t)size, GC_INSTANCE);
    instance->layout = layout;
    instance->class_tag = class_tag;
    return instance;
}

// Mirrored by NATIVE_FAULTS in src/llvm/faults.rs. The immutable table
// is installed by main before any worker starts. A bare runtime or program
// without a handler retains the original process-level diagnostics.
typedef enum {
    FAULT_NULL, FAULT_INDEX, FAULT_OVERFLOW, FAULT_RANGE, FAULT_FORMAT,
    FAULT_NULL_ARGUMENT, FAULT_ARGUMENT, FAULT_IO, FAULT_NOT_FOUND, FAULT_ACCESS,
    FAULT_DISPOSED, FAULT_COUNT
} FaultKind;

static const uint64_t *fault_tags;
static const int64_t fault_layout[] = {1, 0};

void csxx_enable_faults(const uint64_t *tags, int32_t count) {
    if (!tags || count != FAULT_COUNT) FAIL("invalid runtime fault table");
    fault_tags = tags;
}

void csxx_raise(uint64_t tag, void *message) {
    // Runtime exception classes add no fields to Exception.Message.
    // Allocation cannot poll here. The next safepoint traces csxx_pending.
    Instance *exception = csxx_object(sizeof message, fault_layout, tag);
    memcpy(exception->data, &message, sizeof message);
    csxx_pending = exception;
}

void *csxx_string(const char *data, int64_t size);

static void runtime_fault(FaultKind kind, const char *reason) {
    if (!fault_tags) {
        fputs("CSharpX runtime error: ", stderr);
        csxx_fail(reason);
    }
    csxx_raise(fault_tags[kind], csxx_string(reason, (int64_t)strlen(reason)));
}

static Array *new_array(int32_t length, int64_t element_size, const int64_t *layout, int mode) {
    if (length < 0) {
        runtime_fault(FAULT_OVERFLOW, "negative array length");
        return NULL;
    }
    if (element_size <= 0 || (size_t)length > (SIZE_MAX - sizeof(Array)) / (size_t)element_size)
        FAIL("invalid array size");
    Array *array = allocate_storage(sizeof(Array) + (size_t)length * (size_t)element_size, GC_ARRAY, mode);
    array->length = length;
    array->rank = 1;
    array->stride = element_size;
    array->layout = layout;
#ifdef CSXX_TASKS
    atomic_init(&array->owners, 1);
#endif
    return array;
}

void *csxx_array(int32_t length, int64_t element_size, const int64_t *layout) {
    int mode = scalar_vector(element_size, layout) ? SCALAR_VECTOR : ZEROED;
    return new_array(length, element_size, layout, mode);
}

Array *csxx_pool_rent(int32_t minimum) {
    if (minimum < 0) {
        runtime_fault(FAULT_RANGE, "negative minimum buffer length");
        return NULL;
    }
    int32_t capacity = minimum;
    if (minimum > 0 && minimum <= POOL_MAX) {
        capacity = POOL_MIN;
        while (capacity < minimum) capacity *= 2;
    }
    Array *array = new_array(capacity, 1, NULL, RENT_BUFFER);
    array->pool_state = POOL_RENTED;
    if (profile_log) __atomic_fetch_add(&byte_pool.rents, 1, __ATOMIC_RELAXED);
    return array;
}

void csxx_pool_return(Array *value, int32_t clear) {
    Array *array = array_storage(value);
    if (!array) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null rental");
        return;
    }
    if (!pool_state(array)) {
        runtime_fault(FAULT_ARGUMENT, "array was not rented from this pool");
        return;
    }
    int32_t expected = POOL_RENTED;
    if (!__atomic_compare_exchange_n(&array->pool_state, &expected, clear ? POOL_CLEAR : POOL_RETURNED,
                                     0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE)) {
        runtime_fault(FAULT_DISPOSED, "buffer has already been returned");
        return;
    }
    if (profile_log) __atomic_fetch_add(&byte_pool.returns, 1, __ATOMIC_RELAXED);
}

static int can_borrow(Array *array) {
    if (array && pool_state(array) >= POOL_RETURNED) {
        runtime_fault(FAULT_DISPOSED, "buffer has been returned");
        return 0;
    }
    return 1;
}

void csxx_pool_check(Array *value) {
    can_borrow(array_storage(value));
}

#if defined(CSXX_TASKS) || defined(CSXX_QUEUE)
static void copy_result(unsigned char *slot, int64_t stride, uint64_t bits) {
    // Task groups and queue snapshots use the packing in src/llvm/tasks.rs.
    // Preserve float bits and truncate narrow values before copying.
    if (stride == 1) {
        *slot = (unsigned char)bits;
    } else if (stride == 4) {
        uint32_t narrow = (uint32_t)bits;
        memcpy(slot, &narrow, sizeof narrow);
    } else if (stride == 8) {
        memcpy(slot, &bits, sizeof bits);
    } else FAIL("unsupported result width");
}
#endif

// Rectangular arrays share the same contiguous element storage and GC
// descriptor. Preserve both extents even when one of them is zero.
void *csxx_matrix(int32_t rows, int32_t columns, int64_t element_size, const int64_t *layout) {
    if (rows < 0 || columns < 0) {
        runtime_fault(FAULT_OVERFLOW, "negative array length");
        return NULL;
    }
    int64_t count = (int64_t)rows * columns;
    if (count > INT32_MAX) {
        runtime_fault(FAULT_OVERFLOW, "array length overflow");
        return NULL;
    }
    Array *array = new_array((int32_t)count, element_size, layout, ZEROED);
    array->rank = 2;
    array->rows = rows;
    array->columns = columns;
    return array;
}

int32_t csxx_length(void *value) {
    if (!value) FAIL("null array reference");
    return ((Array *)value)->length;
}

int32_t csxx_rank(void *value) {
    if (!value) FAIL("null array reference");
    return ((Array *)value)->rank;
}

int32_t csxx_dimension(void *value, int32_t axis) {
    Array *array = value;
    int32_t rank = csxx_rank(value);
    if ((uint32_t)axis >= (uint32_t)rank) {
        runtime_fault(FAULT_INDEX, "array dimension out of bounds");
        return 0;
    }
    if (rank == 1) return array->length;
    return axis == 0 ? array->rows : array->columns;
}

// Snapshot immutable metadata without throwing, even for a null or returned
// array. Resolve worker proxies before testing the pool state. A rented
// buffer can be returned between accesses, so never cache its payload.
// On a miss generated code uses csxx_at at the original evaluation point.
void *csxx_index_data(Array *owner, int64_t stride, int32_t *length) {
    *length = owner ? owner->length : 0;
    if (!owner || owner->rank != 1 || owner->stride != stride || owner->layout) return NULL;
    Array *storage = array_storage(owner);
    if (stride == 1 && pool_state(storage)) return NULL;
    return storage->data;
}

void *csxx_at(void *value, int32_t index, int64_t element_size) {
    Array *array = value;
    if (!array) {
        runtime_fault(FAULT_NULL, "null array reference");
        return NULL;
    }
    if ((uint32_t)index >= (uint32_t)array->length) {
        runtime_fault(FAULT_INDEX, "array index out of bounds");
        return NULL;
    }
    if (element_size != array->stride) FAIL("array element size mismatch");
#ifdef CSXX_TASKS
    array = array_storage(array);
#endif
    if (element_size == 1 && !can_borrow(array)) return NULL;
    return array->data + (size_t)index * (size_t)element_size;
}

void *csxx_at2(void *value, int32_t row, int32_t column, int64_t element_size) {
    Array *array = value;
    if (!array) {
        runtime_fault(FAULT_NULL, "null array reference");
        return NULL;
    }
    if (array->rank != 2) FAIL("array rank mismatch");
    if ((uint32_t)row >= (uint32_t)array->rows ||
        (uint32_t)column >= (uint32_t)array->columns)
        {
        runtime_fault(FAULT_INDEX, "array index out of bounds");
        return NULL;
    }
    // Both coordinates are in range and rows * columns fits in int32_t.
    return csxx_at(array, row * array->columns + column, element_size);
}

// Accept scalar values only. The C# Length property counts UTF-16 code units.
// Report malformed text to the caller so HTTP errors can be caught.
static const char *check_utf8(const unsigned char *data, size_t size, int32_t *length) {
    // Count the leading ASCII run in words without alignment assumptions
    // or overreading the caller's buffer. Resume scalar validation at the
    // first word containing any non-ASCII byte.
    size_t i = 0;
    while (size - i >= sizeof(uint64_t)) {
        uint64_t word;
        memcpy(&word, data + i, sizeof word);
        if (word & UINT64_C(0x8080808080808080)) break;
        i += sizeof word;
    }
    int32_t units = (int32_t)i;
    while (i < size) {
        unsigned first = data[i++];
        ++units;
        if (first < 0x80) continue;
        if (first < 0xc2 || first > 0xf4) return "CSharpX runtime error: invalid UTF-8";
        size_t extra = first < 0xe0 ? 1 : first < 0xf0 ? 2 : 3;
        if (extra > size - i) return "CSharpX runtime error: incomplete UTF-8 sequence";
        unsigned next = data[i];
        if ((first == 0xe0 && next < 0xa0) || (first == 0xed && next >= 0xa0) ||
            (first == 0xf0 && next < 0x90) || (first == 0xf4 && next >= 0x90))
            return "CSharpX runtime error: invalid UTF-8 scalar";
        if (extra == 3) ++units;
        while (extra--) {
            if ((data[i++] & 0xc0) != 0x80)
                return "CSharpX runtime error: invalid UTF-8 continuation";
        }
    }
    *length = units;
    return NULL;
}

static Text *new_text(int64_t bytes) {
    if (bytes < 0 || bytes > INT32_MAX) FAIL("invalid string size");
    Text *text = allocate(sizeof(Text) + (size_t)bytes + 1, GC_STRING);
    text->bytes = (int32_t)bytes;
    return text;
}

// Only for validated byte ranges with an already known UTF-16 length.
// A recycled object may contain arbitrary old bytes until the copy finishes.
static Text *copy_text(const char *data, int32_t bytes, int32_t units) {
    Text *text = allocate_storage(sizeof(Text) + (size_t)bytes + 1, GC_STRING, COPYING_TEXT);
    text->bytes = bytes;
    text->units = units;
    if (bytes) memcpy(text->data, data, (size_t)bytes);
    text->data[bytes] = '\0';
    return text;
}

static Text *decode_utf8(const char *data, int64_t size, int required) {
    if (size < 0 || size > INT32_MAX) FAIL("invalid string size");
    if (size && !data) FAIL("null string data");
    int32_t units;
    const char *error = check_utf8((const unsigned char *)data, (size_t)size, &units);
    if (error) {
        if (required) csxx_fail(error);
        return NULL;
    }
    return copy_text(data, (int32_t)size, units);
}

void *csxx_string(const char *data, int64_t size) {
    return decode_utf8(data, size, 1);
}

// Snapshot the selected range before validating it. A captured byte array
// can be shared with another task, so a separate validate-then-copy could
// admit malformed UTF-8 if a writer changed bytes in between.
void *csxx_decode_utf8(void *value, int32_t index, int32_t count) {
    Array *array = value;
    if (!array) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null UTF-8 buffer");
        return NULL;
    }
    if (array->rank != 1 || array->stride != 1) FAIL("invalid UTF-8 buffer");
    if (index < 0 || index > array->length || count < 0 || count > array->length - index) {
        runtime_fault(FAULT_RANGE, "invalid UTF-8 byte range");
        return NULL;
    }
    array = array_storage(array);
    if (!can_borrow(array)) return NULL;
#ifdef CSXX_TASKS
    Text *text = new_text(count);
    for (int32_t i = 0; i < count; ++i) {
        text->data[i] = (char)atomic_load_explicit(
            (_Atomic uint8_t *)&array->data[index + i], memory_order_relaxed);
    }
    if (!check_utf8((const unsigned char *)text->data, (size_t)count, &text->units)) return text;
#else
    Text *text = decode_utf8((const char *)array->data + index, count, 0);
    if (text) return text;
#endif
    runtime_fault(FAULT_FORMAT, "invalid UTF-8 byte sequence");
    return NULL;
}

int32_t csxx_strlen(void *value) {
    if (!value) FAIL("null string reference");
    return ((Text *)value)->units;
}

void *csxx_concat(void *left, void *right) {
    Text *a = left, *b = right;
    if (!a) return b ? b : new_text(0);
    if (!b || !b->bytes) return a;
    if (!a->bytes) return b;
    Text *out = new_text((int64_t)a->bytes + b->bytes);
    memcpy(out->data, a->data, (size_t)a->bytes);
    memcpy(out->data + a->bytes, b->data, (size_t)b->bytes);
    out->units = a->units + b->units;
    return out;
}

// Interpolation widths count UTF-16 code units. Check the signed limit
// before negation and widen the UTF-8 size before adding the padding.
void *csxx_align(void *value, int32_t width) {
    Text *text = value;
    if (width < -32767 || width > 32767) FAIL("invalid interpolation alignment");
    int32_t units = width < 0 ? -width : width;
    int32_t length = text ? text->units : 0;
    if (units <= length) return text;
    int32_t spaces = units - length;
    int32_t size = text ? text->bytes : 0;
    Text *out = new_text((int64_t)size + spaces);
    memset(out->data + (width < 0 ? size : 0), ' ', (size_t)spaces);
    if (size) memcpy(out->data + (width < 0 ? 0 : spaces), text->data, (size_t)size);
    out->units = units;
    return out;
}

int32_t csxx_equal(void *left, void *right) {
    Text *a = left, *b = right;
    return a == b || (a && b && a->bytes == b->bytes &&
                      !memcmp(a->data, b->data, (size_t)a->bytes));
}

// All Text instances have already passed UTF-8 validation. Only offsets on
// scalar boundaries can be represented by another UTF-8 string.
static int scalar_width(unsigned char lead) {
    return lead < 0x80 ? 1 : lead < 0xe0 ? 2 : lead < 0xf0 ? 3 : 4;
}

// Lexicographic UTF-16 order puts surrogate pairs before U+E000..U+FFFF.
// For valid UTF-8, the leading byte of a scalar identifies those ranges.
int32_t csxx_compare_ordinal(void *left, void *right) {
    const Text *a = left, *b = right;
    if (a == b) return 0;
    if (!a || !b) return a ? 1 : -1;
    int32_t i = 0;
    while (i < a->bytes && i < b->bytes) {
        unsigned x = (unsigned char)a->data[i], y = (unsigned char)b->data[i];
        if (x != y) {
            if (x >= 0xf0 && (y == 0xee || y == 0xef)) return -1;
            if (y >= 0xf0 && (x == 0xee || x == 0xef)) return 1;
            return x < y ? -1 : 1;
        }
        ++i;
    }
    return (a->bytes > b->bytes) - (a->bytes < b->bytes);
}

static int32_t advance_units(const Text *text, int32_t offset, int32_t units) {
    if (text->bytes == text->units) return offset + units;
    while (units > 0) {
        int width = scalar_width((unsigned char)text->data[offset]);
        units -= width == 4 ? 2 : 1;
        if (units < 0) {
            runtime_fault(FAULT_RANGE, "substring splits a UTF-16 surrogate pair");
            return -1;
        }
        offset += width;
    }
    return offset;
}

static Text *slice(Text *text, int32_t start, int32_t end, int32_t units) {
    if (start == 0 && end == text->bytes) return text;
    return copy_text(text->data + start, end - start, units);
}

static int substring_range(Text *text, int32_t start, int32_t count, int32_t has_count,
                           int32_t *from, int32_t *until) {
    int32_t length = csxx_strlen(text);
    if (start < 0 || start > length) {
        runtime_fault(FAULT_RANGE, "substring start out of range");
        return -1;
    }
    if (!has_count) count = length - start;
    if (count < 0 || count > length - start) {
        runtime_fault(FAULT_RANGE, "substring length out of range");
        return -1;
    }
    int32_t first = advance_units(text, 0, start);
    if (first < 0) return -1;
    int32_t last = count == length - start ? text->bytes : advance_units(text, first, count);
    if (last < 0) return -1;
    *from = first;
    *until = last;
    return count;
}

void *csxx_substring(void *value, int32_t start, int32_t count, int32_t has_count) {
    int32_t first, last;
    int32_t units = substring_range(value, start, count, has_count, &first, &last);
    return units < 0 ? NULL : slice(value, first, last, units);
}

// Unicode White_Space consists entirely of single UTF-16 units.
static int whitespace(const char *data) {
    const unsigned char *p = (const unsigned char *)data;
    if (*p < 0x80) return *p == ' ' || (*p >= 9 && *p <= 13);
    if (*p == 0xc2) return p[1] == 0x85 || p[1] == 0xa0;
    if (scalar_width(*p) != 3) return 0;
    unsigned c = ((*p & 15) << 12) | ((p[1] & 63) << 6) | (p[2] & 63);
    return c == 0x1680 || (c >= 0x2000 && c <= 0x200a) || c == 0x2028 ||
           c == 0x2029 || c == 0x202f || c == 0x205f || c == 0x3000;
}

void *csxx_trim(void *value) {
    Text *text = value;
    int32_t units = csxx_strlen(text);
    int32_t start = 0, end = text->bytes;
    while (start < end && whitespace(text->data + start)) {
        start += scalar_width((unsigned char)text->data[start]);
        --units;
    }
    while (end > start) {
        int32_t i = end - 1;
        while ((text->data[i] & 0xc0) == 0x80) --i;
        if (!whitespace(text->data + i)) break;
        end = i;
        --units;
    }
    return slice(text, start, end, units);
}

// UTF-8 has unique encodings and a leading byte cannot match a continuation
// byte. Byte search is therefore ordinal, including across embedded NULs.
typedef struct {
    const Text *text, *needle;
    int32_t *prefix;
} Search;

static Search search(const Text *text, const Text *needle) {
    if (!text || !needle) FAIL("null string reference");
    Search s = {text, needle, NULL};
    // Use memchr for small delimiters. For longer patterns, reuse a KMP
    // prefix table across both passes to bound the work on repetitive data.
    int32_t n = needle->bytes;
    if (n > 16 && n <= text->bytes) {
        s.prefix = malloc((size_t)n * sizeof *s.prefix);
        if (!s.prefix) FAIL("out of memory");
        s.prefix[0] = 0;
        for (int32_t i = 1, j = 0; i < n; ++i) {
            while (j && needle->data[j] != needle->data[i]) j = s.prefix[j - 1];
            if (needle->data[j] == needle->data[i]) ++j;
            s.prefix[i] = j;
        }
    }
    return s;
}

// The end offset denotes a miss. Callers handle empty patterns separately.
static int32_t find_match(const Search *s, int32_t start) {
    const char *text = s->text->data, *pattern = s->needle->data;
    int32_t end = s->text->bytes, n = s->needle->bytes;
    if (s->prefix) {
        for (int32_t i = start, j = 0; i < end; ++i) {
            while (j && pattern[j] != text[i]) j = s->prefix[j - 1];
            if (pattern[j] == text[i] && ++j == n) return i + 1 - n;
        }
    } else {
        while (start <= end - n) {
            const char *p = memchr(text + start, pattern[0], (size_t)(end - n - start + 1));
            if (!p) break;
            start = (int32_t)(p - text);
            if (n == 1 || !memcmp(p, pattern, (size_t)n)) return start;
            ++start;
        }
    }
    return end;
}

static int32_t match_count(const Search *s, int32_t *hits, int32_t capacity) {
    int32_t count = 0;
    if (s->needle->bytes == 1) {
        const char *data = s->text->data;
        int32_t length = s->text->bytes;
        char target = s->needle->data[0];
        if (length <= 64) {
            for (int32_t i = 0; i < length; ++i) {
                if (data[i] == target) {
                    if (count < capacity) hits[count] = i;
                    ++count;
                }
            }
            return count;
        }
        const char *end = data + length;
        const char *p = data;
        while (p < end) {
            p = memchr(p, target, (size_t)(end - p));
            if (!p) break;
            if (count < capacity) hits[count] = (int32_t)(p - data);
            ++count;
            ++p;
        }
        return count;
    }
    for (int32_t i = 0; i < s->text->bytes;) {
        int32_t hit = find_match(s, i);
        if (hit == s->text->bytes) break;
        if (count < capacity) hits[count] = hit;
        ++count;
        i = hit + s->needle->bytes;
    }
    return count;
}

// Ordinal string operations return UTF-16 offsets even for non-ASCII text.
// find_match works on validated UTF-8 and never matches a continuation byte.
int32_t csxx_string_search(void *value, void *pattern, int32_t op) {
    const Text *text = value, *needle = pattern;
    if (!text || !needle) FAIL("null string reference");
    if (op != 0) {
        if (needle->bytes > text->bytes) return 0;
        int32_t start = op == 1 ? 0 : text->bytes - needle->bytes;
        return memcmp(text->data + start, needle->data, (size_t)needle->bytes) == 0;
    }
    if (needle->bytes == 0) return 0;
    Search s = search(text, needle);
    int32_t at = find_match(&s, 0);
    free(s.prefix);
    if (at == text->bytes) return -1;
    if (text->bytes == text->units) return at;
    int32_t units = 0;
    for (int32_t i = 0; i < at;) {
        int width = scalar_width((unsigned char)text->data[i]);
        units += width == 4 ? 2 : 1;
        i += width;
    }
    return units;
}

int32_t csxx_contains(void *value, void *needle) {
    Search s = search(value, needle);
    int32_t found = !s.needle->bytes || find_match(&s, 0) != s.text->bytes;
    free(s.prefix);
    return found;
}

static Array *text_array(int32_t length) {
    static const int64_t layout[] = {1, 0};
    return csxx_array(length, sizeof(Text *), layout);
}

void *csxx_split(void *value, void *separator) {
    Text *text = value, *sep = separator;
    if (!text) FAIL("null string reference");
    Search s = {0};
    int32_t count = 0;
    // Cache the first boundaries on the stack. Long lists retain bounded
    // scratch space and resume the search at the last cached boundary.
    enum { CACHED = 16 };
    int32_t hits[CACHED];
    if (sep && sep->bytes) {
        s = search(text, sep);
        count = match_count(&s, hits, CACHED);
    }
    if (count == INT32_MAX) FAIL("too many split fields");
    Array *array = text_array(count + 1);
    Text **parts = (Text **)array->data;
    int32_t start = 0;
    // Many adjacent delimiters can share a single empty immutable string.
    Text *empty = NULL;
    for (int32_t i = 0; i <= count; ++i) {
        int32_t hit = i == count ? text->bytes : i < CACHED ? hits[i] : find_match(&s, start);
        if (!count) {
            parts[i] = text;
        } else if (hit == start) {
            if (!empty) empty = new_text(0);
            parts[i] = empty;
        } else if (text->bytes == text->units) {
            // Every byte of an ASCII string already represents one unit.
            parts[i] = copy_text(text->data + start, hit - start, hit - start);
        } else {
            parts[i] = csxx_string(text->data + start, hit - start);
        }
        if (i < count) start = hit + sep->bytes;
    }
    if (s.prefix) free(s.prefix);
    return array;
}

void *csxx_replace(void *value, void *old_value, void *new_value) {
    Text *text = value, *old = old_value, *replacement = new_value;
    Search s = search(text, old);
    if (!old->bytes) FAIL("cannot replace an empty string");
    int32_t count = match_count(&s, NULL, 0);
    if (!count) {
        free(s.prefix);
        return text;
    }
    int32_t width = replacement ? replacement->bytes : 0;
    int32_t units = replacement ? replacement->units : 0;
    Text *out = new_text(text->bytes + (int64_t)count * (width - old->bytes));
    out->units = (int32_t)(text->units + (int64_t)count * (units - old->units));
    char *dest = out->data;
    int32_t start = 0;
    for (int32_t i = 0; i < count; ++i) {
        int32_t hit = find_match(&s, start);
        memcpy(dest, text->data + start, (size_t)(hit - start));
        dest += hit - start;
        if (width) memcpy(dest, replacement->data, (size_t)width);
        dest += width;
        start = hit + old->bytes;
    }
    memcpy(dest, text->data + start, (size_t)(text->bytes - start));
    free(s.prefix);
    return out;
}

void *csxx_join(void *separator, void *values) {
    Text *sep = separator;
    Array *array = values;
    int32_t count = csxx_length(array);
    if (array->stride != sizeof(Text *)) FAIL("array element size mismatch");
    Text **parts = (Text **)array->data;
    int64_t size = count && sep ? (int64_t)(count - 1) * sep->bytes : 0;
    for (int32_t i = 0; i < count; ++i) {
        if (parts[i]) size += parts[i]->bytes;
    }
    Text *out = new_text(size);
    char *dest = out->data;
    for (int32_t i = 0; i < count; ++i) {
        if (i && sep) {
            memcpy(dest, sep->data, (size_t)sep->bytes);
            dest += sep->bytes;
            out->units += sep->units;
        }
        if (parts[i]) {
            memcpy(dest, parts[i]->data, (size_t)parts[i]->bytes);
            dest += parts[i]->bytes;
            out->units += parts[i]->units;
        }
    }
    return out;
}

// XXH32, adapted from xxHash v0.8.3 by Yann Collet. BSD 2-Clause.
// See runtime/third_party/xxhash/LICENSE. Hash raw bytes including NUL.
// The public array path must not use a wide load on live worker storage.
static inline uint32_t hash_word(const unsigned char *p, int shared) {
    if (shared) {
        uint32_t word = 0;
        for (int j = 0; j < 4; j++)
            word |= (uint32_t)__atomic_load_n(p + j, __ATOMIC_RELAXED) << (8 * j);
        return word;
    }
    uint32_t word;
    memcpy(&word, p, sizeof word);
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    word = __builtin_bswap32(word);
#endif
    return word;
}

static inline uint32_t hash_rotate(uint32_t word, unsigned n) {
    return (word << n) | (word >> (32 - n));
}

static inline uint32_t hash_bytes(const unsigned char *p, int32_t length, uint32_t seed, int shared) {
    const uint32_t k1 = 0x9e3779b1U, k2 = 0x85ebca77U, k3 = 0xc2b2ae3dU;
    const uint32_t k4 = 0x27d4eb2fU, k5 = 0x165667b1U;
    int32_t n = length;
    uint32_t h = seed + k5;
    if (n >= 16) {
        uint32_t words[4] = {seed + k1 + k2, seed + k2, seed, seed - k1};
        do {
            for (int j = 0; j < 4; ++j)
                words[j] = hash_rotate(words[j] + hash_word(p + 4 * j, shared) * k2, 13) * k1;
            p += 16;
            n -= 16;
        } while (n >= 16);
        h = hash_rotate(words[0], 1) + hash_rotate(words[1], 7)
            + hash_rotate(words[2], 12) + hash_rotate(words[3], 18);
    }
    h += (uint32_t)length;
    for (; n >= 4; p += 4, n -= 4)
        h = hash_rotate(h + hash_word(p, shared) * k3, 17) * k4;
    for (; n > 0; p++, n--) {
        uint32_t byte = shared ? __atomic_load_n(p, __ATOMIC_RELAXED) : *p;
        h = hash_rotate(h + byte * k5, 11) * k1;
    }
    h = (h ^ (h >> 15)) * k2;
    h = (h ^ (h >> 13)) * k3;
    return h ^ (h >> 16);
}

// Class instances and arrays compare by identity. IDs are stable across
// collections, independent of address layout, and may collide after wraparound.
// Immutable string objects have an otherwise unused identity word. A
// zero hash is valid and simply recomputes. Never write to literals.
uint32_t csxx_hash(void *value, int32_t nested) {
    Object *object = value;
    if (!object) {
        if (!nested) FAIL("null dictionary key");
        return 0;
    }
    if (object->kind != GC_STRING && object->kind != GC_LITERAL)
        return object->identity;
    Text *text = value;
    if (object->kind == GC_STRING) {
        uint32_t cached = __atomic_load_n(&object->identity, __ATOMIC_RELAXED);
        if (cached) return cached;
    }
    uint32_t hash = hash_bytes((const unsigned char *)text->data, text->bytes, 0, 0);
    if (object->kind == GC_STRING)
        __atomic_store_n(&object->identity, hash, __ATOMIC_RELAXED);
    return hash;
}

// Only pass strings to NUL-terminated APIs if they contain no embedded NUL.
static int c_string(const Text *text) {
    return text && !memchr(text->data, 0, (size_t)text->bytes);
}

#if defined(CSXX_LISTENER) || defined(CSXX_HTTP)
// Use the same bounded token syntax for outbound and inbound HTTP.
static int valid_bearer_token(const Text *token) {
    if (!token || token->bytes < 32 || token->bytes > 256) return 0;
    size_t base = strspn(token->data,
        "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~+/");
    return base >= 32 && base + strspn(token->data + base, "=") == (size_t)token->bytes;
}
#endif

void *csxx_from_i64(int64_t value) {
    char number[32];
    int length = snprintf(number, sizeof number, "%" PRId64, value);
    return csxx_string(number, length);
}

// Read the length from Text so embedded NULs do not hide invalid suffixes.
// Leading zeroes are allowed. An explicit N0 differs from a bare N.
static int number_precision(const Text *spec, int fallback) {
    if (!spec || spec->bytes <= 1) return fallback;
    int width = 0;
    for (int i = 1; i < spec->bytes; ++i) {
        unsigned digit = (unsigned)(spec->data[i] - '0');
        if (digit > 9 || width > 9) return -1;
        width = width * 10 + (int)digit;
    }
    return width;
}

// The integer digits include any sign. Group after rounding so a carry
// across a power of ten also changes the number of separators.
static Text *grouped_number(const char *number, int count, const char *fraction, int precision) {
    int sign = number[0] == '-';
    int separators = (count - sign - 1) / 3;
    Text *out = new_text(count + separators + (precision ? 1 + precision : 0));
    out->units = out->bytes;
    char *next = out->data;
    for (int i = 0; i < count; ++i) {
        if (i > sign && (count - i) % 3 == 0) *next++ = ',';
        *next++ = number[i];
    }
    if (precision) {
        *next++ = '.';
        if (fraction) memcpy(next, fraction, (size_t)precision);
        else memset(next, '0', (size_t)precision);
    }
    return out;
}

void *csxx_format_integer(int64_t value, int32_t bits, void *format) {
    Text *spec = format;
    char kind = spec && spec->bytes ? spec->data[0] : 'D';
    int grouped = kind == 'N' || kind == 'n';
    if (kind == 'G' || kind == 'g') {
        if (spec->bytes != 1) goto invalid;
    } else if (!grouped && kind != 'D' && kind != 'd' && kind != 'X' && kind != 'x') {
        goto invalid;
    }
    int precision = number_precision(spec, grouped ? 2 : 0);
    if (precision < 0) goto invalid;
    char number[101]; // Sign, 99 digits and the trailing sentinel.
    int width = grouped || !precision ? 1 : precision;
    // A negative int prints only its original 32 bits in hexadecimal.
    uint64_t raw = bits == 32 ? (uint32_t)value : (uint64_t)value;
    int n;
    if (kind == 'X') n = snprintf(number, sizeof number, "%.*" PRIX64, width, raw);
    else if (kind == 'x') n = snprintf(number, sizeof number, "%.*" PRIx64, width, raw);
    else if (bits < 0) n = snprintf(number, sizeof number, "%.*" PRIu64, width, raw);
    else n = snprintf(number, sizeof number, "%.*" PRId64, width, value);
    if (n < 0 || (size_t)n >= sizeof number) FAIL("cannot format number");
    if (grouped) return grouped_number(number, n, NULL, precision);
    return csxx_string(number, n);
invalid:
    runtime_fault(FAULT_FORMAT, "expected G, D, X or N with precision from 0 to 99 for D, X and N");
    return NULL;
}

// C programs start in the "C" locale. Find a precision that round-trips the
// original type, keeping fixed-point notation for small integral powers of ten.
void *csxx_from_double(double value, int32_t single) {
    if (single) value = (float)value;
    if (isnan(value)) return csxx_string("NaN", 3);
    if (isinf(value))
        return value < 0 ? csxx_string("-Infinity", 9) : csxx_string("Infinity", 8);
    char number[64];
    int max_digits = single ? 9 : 17;
    for (int digits = 1; digits <= max_digits; ++digits) {
        int length = snprintf(number, sizeof number, "%.*G", digits, value);
        if (length < 0 || (size_t)length >= sizeof number) FAIL("cannot format number");
        double parsed = single ? (double)strtof(number, NULL) : strtod(number, NULL);
        if (parsed != value) continue;
        char *exp = strchr(number, 'E');
        if (exp && exp[1] == '+' && atoi(exp + 2) < max_digits) continue;
        return csxx_string(number, length);
    }
    FAIL("cannot round-trip number");
}

void *csxx_format_double(double value, int32_t single, void *format) {
    Text *spec = format;
    if (!spec || !spec->bytes) return csxx_from_double(value, single);
    int precision = number_precision(spec, 2);
    if ((spec->data[0] != 'N' && spec->data[0] != 'n') || precision < 0) {
        runtime_fault(FAULT_FORMAT, "expected N with precision from 0 to 99");
        return NULL;
    }
    if (!isfinite(value)) return csxx_from_double(value, single);
    // One sign, 309 whole digits, one decimal point, 99 places and a sentinel.
    char number[1 + (DBL_MAX_10_EXP + 1) + 1 + 99 + 1];
    // Native callers can change this thread's rounding mode. Keep N formatting
    // ties-to-even and restore the caller's mode before any allocation or fault.
    int mode = fegetround();
    if (mode < 0 || (mode != FE_TONEAREST && fesetround(FE_TONEAREST)))
        FAIL("cannot select nearest rounding");
    int n = snprintf(number, sizeof number, "%.*f", precision, value);
    if (mode != FE_TONEAREST && fesetround(mode))
        FAIL("cannot restore rounding mode");
    if (n <= precision || (size_t)n >= sizeof number) FAIL("cannot format number");
    int count = precision ? n - precision - 1 : n;
    return grouped_number(number, count, number + n - precision, precision);
}

static int end_of_number(const char *s) {
    while (isspace((unsigned char)*s)) ++s;
    return !*s;
}

enum { INTEGER_OK, INTEGER_INVALID, INTEGER_OVERFLOW };

static int number_space(unsigned char c) {
    return c == ' ' || (c >= '\t' && c <= '\r');
}

// Adapted from Rust 1.97.1 core::num::imp::dec2flt::{common,parse}.
// Copyright (c) The Rust Project Contributors, MIT. See third_party/rust.
// The caller establishes eight readable, unshared bytes. memcpy works
// even on an unaligned slice. All arithmetic intentionally wraps in u64.
static inline int packed_prefix(const unsigned char *p, uint32_t *out) {
    uint64_t v;
    memcpy(&v, p, sizeof v);
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    v = __builtin_bswap64(v);
#endif
    uint64_t low = v - UINT64_C(0x3030303030303030);
    uint64_t flags = ((v + UINT64_C(0x4646464646464646)) | low) & UINT64_C(0x8080808080808080);
    // Valid low lanes cannot propagate carry or borrow. Only the first
    // flag is meaningful. Discard the delimiter and left-pad with zeros.
    int count = 8;
    if (flags) {
        count = __builtin_ctzll(flags) / 8;
        if (!count) return 0;
        low <<= (8 - count) * 8;
    }
    const uint64_t pairs = low * 10 + (low >> 8);
    const uint64_t mask = UINT64_C(0x000000ff000000ff);
    uint64_t a = (pairs & mask) * UINT64_C(0x000f424000000064);
    uint64_t b = ((pairs >> 16) & mask) * UINT64_C(0x0000271000000001);
    *out = (uint32_t)((a + b) >> 32);
    return count;
}

static int eight_digits(const unsigned char *p, uint32_t *out) {
    return packed_prefix(p, out) == 8;
}

static inline unsigned char read_octet(const unsigned char *p, int shared) {
    return shared ? __atomic_load_n(p, __ATOMIC_RELAXED) : *p;
}

// A prefix accepts a leading sign only for signed targets and never skips
// whitespace. Complete fields keep scanning after overflow so that a malformed
// suffix takes precedence over a range error. No read relies on a sentinel.
static int parse_decimal(const char *data, int32_t length, int32_t bits,
                         int64_t *result, int32_t *consumed, int shared) {
    *result = 0;
    if (consumed) *consumed = 0;
    if (!data || length <= 0 || (bits != 8 && bits != 32 && bits != 64 && bits != -32 && bits != -64))
        return INTEGER_INVALID;
    const unsigned char *p = (const unsigned char *)data;
    const unsigned char *end = p + length;
    // At most nine positive digits fit every target except byte. A
    // tenth digit must restart the general checked path, never truncate.
    if (!shared && (consumed || length <= 9)) {
        uint32_t value = 0;
        const unsigned char *cursor = p, *limit = length > 9 ? p + 9 : end;
        if (length >= 8) cursor += packed_prefix(cursor, &value);
        while (cursor < limit && (unsigned)(*cursor - '0') < 10)
            value = value * 10 + (*cursor++ - '0');
        if (cursor == end || (consumed && cursor != p && (unsigned)(*cursor - '0') >= 10)) {
            if (bits == 8 && value > UINT8_MAX) return INTEGER_OVERFLOW;
            *result = value;
            if (consumed) *consumed = (int32_t)(cursor - p);
            return INTEGER_OK;
        }
    }
    if (!consumed) {
        while (p < end && number_space(read_octet(p, shared))) ++p;
    }
    int negative = 0;
    if (p < end && (!consumed || bits == 32 || bits == 64)) {
        unsigned char sign = read_octet(p, shared);
        negative = sign == '-';
        if (negative || sign == '+') ++p;
    }
    const unsigned char *digits = p;
    uint64_t magnitude = 0;
    int overflow = 0;
    uint32_t first;
    if (!shared && end - p >= 8 && eight_digits(p, &first)) {
        magnitude = first;
        p += 8;
    }
    while (p < end) {
        unsigned digit = (unsigned)read_octet(p, shared) - '0';
        if (digit >= 10) break;
        ++p;
        if (magnitude > UINT64_MAX / 10 ||
            (magnitude == UINT64_MAX / 10 && digit > UINT64_MAX % 10))
            overflow = 1;
        else magnitude = magnitude * 10 + digit;
    }
    if (p == digits) return INTEGER_INVALID;
    if (!consumed) {
        while (p < end && number_space(read_octet(p, shared))) ++p;
        if (p != end) return INTEGER_INVALID;
    }
    uint64_t limit;
    if (bits == 8 || bits < 0)
        limit = negative ? 0 : bits == 8 ? UINT8_MAX : bits == -32 ? UINT32_MAX : UINT64_MAX;
    else
        limit = (uint64_t)(bits == 32 ? INT32_MAX : INT64_MAX) + negative;
    if (overflow || magnitude > limit) return INTEGER_OVERFLOW;
    uint64_t raw = negative ? 0 - magnitude : magnitude;
    memcpy(result, &raw, sizeof raw);
    if (consumed) *consumed = (int32_t)(p - (const unsigned char *)data);
    return INTEGER_OK;
}

static int parse_integer_bytes(const char *data, int32_t length, int32_t bits, int64_t *result) {
    return parse_decimal(data, length, bits, result, NULL, 0);
}

static int parse_integer(Text *text, int32_t bits, int64_t *result) {
    return parse_integer_bytes(text ? text->data : NULL, text ? text->bytes : 0, bits, result);
}

static int64_t checked_integer(const char *data, int32_t length, int32_t bits) {
    int64_t number;
    int status = parse_integer_bytes(data, length, bits, &number);
    if (status == INTEGER_INVALID) {
        runtime_fault(FAULT_FORMAT, "invalid integer");
        return 0;
    }
    if (status == INTEGER_OVERFLOW) {
        runtime_fault(FAULT_OVERFLOW, "integer out of range");
        return 0;
    }
    return number;
}

int64_t csxx_parse_slice(Text *text, int32_t start, int32_t count, int32_t has_count, int32_t bits) {
    int32_t first, last;
    if (substring_range(text, start, count, has_count, &first, &last) < 0) return 0;
    return checked_integer(text->data + first, last - first, bits);
}

int64_t csxx_parse_i64(void *value, int32_t bits) {
    Text *text = value;
    return checked_integer(text ? text->data : NULL, text ? text->bytes : 0, bits);
}

// Compiler-private view for a nonescaping split on a one-byte separator.
// Its only managed field is the immutable owner. Offsets live inside the
// same traced object, including the final boundary at the end of the text.
typedef struct {
    Text *owner;
    int32_t length;
    int32_t ends[];
} SplitView;

void *csxx_split_view(void *value, void *separator, Instance *previous) {
    Text *text = value, *sep = separator;
    if (!text) FAIL("null string reference");
    if (!sep || sep->bytes != 1) FAIL("invalid split view separator");
    Search s = search(text, sep);
    int32_t hits[16];
    int32_t count = match_count(&s, hits, 16);
    if (count == INT32_MAX) FAIL("too many split fields");
    static const int64_t layout[] = {1, 0};
    int64_t size = sizeof(SplitView) + ((int64_t)count + 1) * sizeof(int32_t);
    // Only a non-escaping compiler-private split has this layout. Keep
    // small offsets across iterations but let a one-off large table die.
    Instance *instance = previous;
    if (!instance || instance->layout != layout ||
        instance->object.size < sizeof(Instance) + (size_t)size ||
        instance->object.size > sizeof(Instance) + 1024)
        instance = csxx_object(size, layout, 0);
    SplitView *view = (SplitView *)instance->data;
    view->owner = text;
    view->length = count + 1;
    if (count <= 16) {
        memcpy(view->ends, hits, (size_t)count * sizeof(int32_t));
    } else {
        match_count(&s, view->ends, count);
    }
    view->ends[count] = text->bytes;
    return instance;
}

int32_t csxx_view_length(void *value) {
    if (!value) {
        runtime_fault(FAULT_NULL, "null array reference");
        return 0;
    }
    return ((SplitView *)((Instance *)value)->data)->length;
}

static const char *view_field(void *value, int32_t index, int32_t *length) {
    if (!value) {
        runtime_fault(FAULT_NULL, "null array reference");
        return NULL;
    }
    SplitView *view = (SplitView *)((Instance *)value)->data;
    if ((uint32_t)index >= (uint32_t)view->length) {
        runtime_fault(FAULT_INDEX, "array index out of bounds");
        return NULL;
    }
    int32_t start = index ? view->ends[index - 1] + 1 : 0;
    *length = view->ends[index] - start;
    return view->owner->data + start;
}

void *csxx_view_text(void *value, int32_t index) {
    int32_t length;
    const char *data = view_field(value, index, &length);
    if (!data) return NULL;
    Text *owner = ((SplitView *)((Instance *)value)->data)->owner;
    return owner->bytes == owner->units ? copy_text(data, length, length)
                                        : csxx_string(data, length);
}

int64_t csxx_view_integer(void *value, int32_t index, int32_t bits) {
    int32_t length;
    const char *data = view_field(value, index, &length);
    if (!data) return 0;
    if (length > 0 && length <= 9 && bits != 8) {
        uint32_t number = (unsigned)(unsigned char)data[0] - '0';
        if (number < 10) {
            int32_t i = 1;
            while (i < length) {
                unsigned digit = (unsigned)(unsigned char)data[i] - '0';
                if (digit >= 10) break;
                number = number * 10 + digit;
                ++i;
            }
            if (i == length) return number;
        }
    }
    return checked_integer(data, length, bits);
}

static void store_integer(void *out_storage, int32_t bits, int64_t number) {
    if (bits == 8) {
        uint8_t narrow = (uint8_t)number;
#ifdef CSXX_TASKS
        atomic_store_explicit((_Atomic uint8_t *)out_storage, narrow, memory_order_relaxed);
#else
        memcpy(out_storage, &narrow, sizeof narrow);
#endif
    } else if (bits == 32 || bits == -32) {
        uint32_t narrow = (uint32_t)number;
#ifdef CSXX_TASKS
        atomic_store_explicit((_Atomic uint32_t *)out_storage, narrow, memory_order_relaxed);
#else
        memcpy(out_storage, &narrow, sizeof narrow);
#endif
    } else {
        if (bits != 64 && bits != -64) FAIL("invalid integer size");
#ifdef CSXX_TASKS
        atomic_store_explicit((_Atomic int64_t *)out_storage, number, memory_order_relaxed);
#else
        memcpy(out_storage, &number, sizeof number);
#endif
    }
}

int32_t csxx_try_parse_i64(void *value, void *out_storage, int32_t bits) {
    int64_t number;
    int status = parse_integer(value, bits, &number);
    store_integer(out_storage, bits, number);
    return status == INTEGER_OK;
}

static int number_word(const char *s, const char *word) {
    while (*word) {
        if (tolower((unsigned char)*s) != *word) return 0;
        ++s;
        ++word;
    }
    return end_of_number(s);
}

double csxx_parse_double(void *value) {
    Text *text = value;
    if (!c_string(text)) {
        runtime_fault(FAULT_FORMAT, "invalid floating-point number");
        return 0;
    }
    const char *s = text->data;
    while (isspace((unsigned char)*s)) ++s;
    if (*s == '+' || *s == '-') ++s;
    // strtod also accepts hex floats, abbreviated infinities and NaN payloads.
    if ((*s == '0' && (s[1] == 'x' || s[1] == 'X')) ||
        (isalpha((unsigned char)*s) && !number_word(s, "nan") && !number_word(s, "infinity"))) {
        runtime_fault(FAULT_FORMAT, "invalid floating-point number");
        return 0;
    }
    char *end;
    double number = strtod(text->data, &end);
    if (end == text->data || !end_of_number(end)) {
        runtime_fault(FAULT_FORMAT, "invalid floating-point number");
        return 0;
    }
    return number;
}

#ifdef _WIN32
// Keep redirected streams byte-exact. Use UTF-16 for native Windows consoles,
// paths and arguments without changing the console's shared code page.
static HANDLE console(DWORD stream) {
    HANDLE handle = GetStdHandle(stream);
    DWORD mode;
    return GetConsoleMode(handle, &mode) ? handle : NULL;
}

static int wide_input;

// A process started without all three standard handles can have a negative
// descriptor. Passing it to _setmode would invoke the CRT abort handler.
static void set_mode(FILE *stream, int mode) {
    int descriptor = _fileno(stream);
    if (descriptor >= 0 && _setmode(descriptor, mode) < 0)
        FAIL("cannot configure standard stream");
}

static void init_streams(void) {
    // The main thread also calls this before starting the first worker.
    // Once a worker exists, all accesses to these flags are read-only.
    static int ready;
    if (ready) return;
    wide_input = console(STD_INPUT_HANDLE) != NULL;
    set_mode(stdin, wide_input ? _O_U16TEXT : _O_BINARY);
    set_mode(stdout, _O_BINARY);
    set_mode(stderr, _O_BINARY);
    ready = 1;
}

static wchar_t *to_wide(const Text *text) {
    wchar_t *data = malloc(((size_t)text->units + 1) * sizeof(wchar_t));
    if (!data) FAIL("out of memory");
    if (text->units && !MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text->data,
                                           text->bytes, data, text->units))
        FAIL("UTF-8 conversion failed");
    data[text->units] = 0;
    return data;
}

static Text *from_wide(const wchar_t *data, int units) {
    if (!units) return new_text(0);
    int bytes = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, data, units, NULL, 0, NULL, NULL);
    if (!bytes) FAIL("invalid UTF-16");
    Text *text = new_text(bytes);
    text->units = units;
    if (!WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, data, units, text->data, bytes, NULL, NULL))
        FAIL("UTF-16 conversion failed");
    return text;
}

// A console write can be partial and very large requests can exhaust the
// console's buffer. Avoid choosing a chunk boundary inside a surrogate pair.
static void write_console(HANDLE handle, const wchar_t *data, DWORD length) {
    while (length) {
        DWORD count = length > 16384 ? 16384 : length;
        if (count < length && IS_HIGH_SURROGATE(data[count - 1])) --count;
        DWORD written;
        if (!WriteConsoleW(handle, data, count, &written, NULL) || !written)
            FAIL("console write failed");
        data += written;
        length -= written;
    }
}
#endif

void *csxx_args(int32_t argc, char **argv) {
#ifdef _WIN32
    init_streams();
    (void)argv;
    int count;
    wchar_t **wide = CommandLineToArgvW(GetCommandLineW(), &count);
    if (!wide) FAIL("cannot read command-line arguments");
    argc = count;
#endif
    Array *args = text_array(argc > 0 ? argc - 1 : 0);
    for (int i = 1; i < argc; ++i) {
        Text **slot = csxx_at(args, i - 1, sizeof(Text *));
#ifdef _WIN32
        *slot = from_wide(wide[i], (int)wcslen(wide[i]));
#else
        *slot = csxx_string(argv[i], (int64_t)strlen(argv[i]));
#endif
    }
#ifdef _WIN32
    LocalFree(wide);
#endif
    return args;
}

static int write_text(FILE *out, const Text *text) {
    return !text || fwrite(text->data, 1, (size_t)text->bytes, out) == (size_t)text->bytes;
}

// Serialize entire calls, including the CR/LF state across consecutive reads.
// Keep input independent so a blocked ReadLine does not prevent writes.
static void print_text(FILE *out, Text *text, int32_t newline) {
#ifdef _WIN32
    init_streams();
    HANDLE handle = console(out == stderr ? STD_ERROR_HANDLE : STD_OUTPUT_HANDLE);
    if (handle) {
        if (text && text->units) {
            wchar_t *data = to_wide(text);
            write_console(handle, data, (DWORD)text->units);
            free(data);
        }
        if (newline) write_console(handle, L"\r\n", 2);
        return;
    }
#endif
    if (!write_text(out, text) || (newline && fputc('\n', out) == EOF) || fflush(out))
        FAIL("console write failed");
}

void csxx_print(void *value, int32_t newline, int32_t err) {
    FILE *out = err ? stderr : stdout;
    CSXX_LOCK(out);
    print_text(out, value, newline);
    CSXX_UNLOCK(out);
}

_Noreturn void csxx_unhandled(void *value) {
    Instance *exception = value;
    // Every derived exception preserves System.Exception.Message at offset 0.
    Text *message;
    memcpy(&message, exception->data, sizeof message);
    CSXX_LOCK(stderr);
    if (exception->layout == fault_layout) fputs("CSharpX runtime error: ", stderr);
    else fputs(message ? "Unhandled exception: " : "Unhandled exception", stderr);
    fflush(stderr);
    print_text(stderr, message, 1);
    CSXX_UNLOCK(stderr);
    terminate_runtime();
}

// Read into a reusable temporary buffer so non-seekable streams work too.
typedef struct {
    char *data;
    size_t size, capacity;
} Buffer;

static void append_bytes(Buffer *buf, const void *bytes, size_t count) {
    if (count > INT32_MAX - buf->size) FAIL("text input too large");
    if (buf->size + count > buf->capacity) {
        size_t capacity = buf->capacity ? buf->capacity * 2 : 256;
        if (capacity < buf->size + count) capacity = buf->size + count;
        char *data = realloc(buf->data, capacity);
        if (!data) FAIL("out of memory");
        buf->capacity = capacity;
        buf->data = data;
    }
    memcpy(buf->data + buf->size, bytes, count);
    buf->size += count;
}

#ifndef CSXX_NATIVE_INPUT
// Only regular files can be read ahead. Pipes and terminals may need to
// produce a line immediately, even if the other end stays open. Programs
// linked with native sources must leave subsequent bytes available to stdio.
static int regular_input(void) {
#ifdef _WIN32
    return !wide_input && GetFileType(GetStdHandle(STD_INPUT_HANDLE)) == FILE_TYPE_DISK;
#else
    struct stat status;
    return !fstat(fileno(stdin), &status) && S_ISREG(status.st_mode);
#endif
}

static int ascii_bytes(const char *data, size_t count) {
    size_t i = 0;
    uint64_t mask = 0;
    for (; i + sizeof mask <= count; i += sizeof mask) {
        uint64_t word;
        memcpy(&word, data + i, sizeof word);
        mask |= word;
    }
    for (; i < count; ++i) mask |= (unsigned char)data[i];
    return (mask & UINT64_C(0x8080808080808080)) == 0;
}

// The stream lock protects the entire cursor, including a CR at the end
// of a block. Never store a managed pointer in the shared input buffer.
static Text *read_regular_line(void) {
    static char block[16384];
    static size_t cursor, end;
    static int after_cr, has_cr, is_ascii;
    Buffer buf = {0};
    for (;;) {
        if (cursor == end) {
            cursor = 0;
            end = fread(block, 1, sizeof block, stdin);
            if (ferror(stdin)) FAIL("console read failed");
            if (!end) {
                if (!buf.size) return NULL;
                break;
            }
            has_cr = memchr(block, '\r', end) != NULL;
            is_ascii = ascii_bytes(block, end);
        }
        if (after_cr) {
            after_cr = 0;
            if (block[cursor] == '\n') {
                ++cursor;
                continue;
            }
        }

        size_t start = cursor;
        if (has_cr) {
            while (cursor < end && block[cursor] != '\r' && block[cursor] != '\n')
                ++cursor;
        } else {
            const char *lf = memchr(block + cursor, '\n', end - cursor);
            cursor = lf ? (size_t)(lf - block) : end;
        }
        size_t length = cursor - start;
        if (cursor < end) {
            after_cr = block[cursor++] == '\r';
            if (!buf.size) {
                return is_ascii
                    ? copy_text(block + start, (int32_t)length, (int32_t)length)
                    : csxx_string(block + start, (int64_t)length);
            }
            append_bytes(&buf, block + start, length);
            break;
        }
        append_bytes(&buf, block + start, length);
    }
    Text *line = csxx_string(buf.data, (int64_t)buf.size);
    free(buf.data);
    return line;
}
#endif

static int next_input(void) {
#ifdef _WIN32
    if (wide_input) {
        wint_t c = _fgetwc_nolock(stdin);
        return c == WEOF ? EOF : (int)c;
    }
    return _fgetc_nolock(stdin);
#else
    // csxx_read_line owns stdin's lock across the whole call.
    return getc_unlocked(stdin);
#endif
}

static void *read_line(void) {
#ifdef _WIN32
    init_streams();
#endif
#ifndef CSXX_NATIVE_INPUT
    static int regular = -1;
    if (regular < 0) regular = regular_input();
    if (regular) return read_regular_line();
#endif
    // Consume an optional LF on the next read. A lone CR can end a line
    // without blocking on another character.
    static int after_cr;
    int c = next_input();
    if (after_cr && c == '\n') c = next_input();
    // Keep short UTF-8 lines on the stack. Fill longer lines a block at a
    // time without reading ahead past a terminator on pipes or terminals.
    char block[512];
    size_t used = 0;
    Buffer buf = {0};
    while (c != EOF && c != '\r' && c != '\n') {
#ifdef _WIN32
        if (wide_input) {
            wchar_t unit = (wchar_t)c;
            append_bytes(&buf, &unit, sizeof unit);
        } else
#endif
        {
            if (used == sizeof block) {
                append_bytes(&buf, block, used);
                used = 0;
            }
            block[used++] = (char)c;
        }
        c = next_input();
    }
    if (ferror(stdin)) FAIL("console read failed");
    after_cr = c == '\r';
    if (c == EOF && !buf.size && !used) return NULL;
    if (!buf.size) return csxx_string(block, (int64_t)used);
    if (used) append_bytes(&buf, block, used);
    Text *result;
#ifdef _WIN32
    if (wide_input)
        result = from_wide((const wchar_t *)buf.data, (int)(buf.size / sizeof(wchar_t)));
    else
#endif
        result = csxx_string(buf.data, (int64_t)buf.size);
    free(buf.data);
    return result;
}

void *csxx_read_line(void) {
    CSXX_LOCK(stdin);
    void *result = read_line();
    CSXX_UNLOCK(stdin);
    return result;
}

int32_t csxx_file_exists(void *name) {
    Text *path = name;
    if (!c_string(path) || !path->bytes) return 0;
#ifdef _WIN32
    wchar_t *wide = to_wide(path);
    DWORD flags = GetFileAttributesW(wide);
    free(wide);
    return flags != INVALID_FILE_ATTRIBUTES && !(flags & FILE_ATTRIBUTE_DIRECTORY);
#else
    struct stat info;
    return !stat(path->data, &info) && !S_ISDIR(info.st_mode);
#endif
}

static FILE *open_binary(const Text *path, char mode, int update) {
    if (!c_string(path) || !path->bytes) {
        runtime_fault(path ? FAULT_ARGUMENT : FAULT_NULL_ARGUMENT, "invalid file path");
        return NULL;
    }
#ifdef _WIN32
    wchar_t *wide = to_wide(path);
    wchar_t options[] = {(wchar_t)mode, L'b', update ? L'+' : 0, 0};
    FILE *file;
#ifdef CSXX_STREAMS
    if (mode == 'o' || mode == 'x' || mode == 'p' || mode == 't') {
        int flags = mode == 'o' ? _O_WRONLY : _O_RDWR;
        flags |= mode == 't' ? _O_TRUNC : _O_CREAT;
        if (mode == 'x') flags |= _O_EXCL;
        int fd = _wopen(wide, _O_BINARY | _O_NOINHERIT | flags, _S_IREAD | _S_IWRITE);
        file = fd < 0 ? NULL : _fdopen(fd, mode == 'o' ? "wb" : "r+b");
        if (!file && fd >= 0) _close(fd);
    } else
#endif
    file = _wfopen(wide, options);
    int code = errno;
    free(wide);
#else
    char options[] = {mode, 'b', update ? '+' : 0, 0};
    FILE *file;
#ifdef CSXX_STREAMS
    if (mode == 'o' || mode == 'x' || mode == 'p' || mode == 't') {
        // Select creation and truncation in the same syscall as the open.
        int flags = mode == 'o' ? O_WRONLY : O_RDWR;
        flags |= mode == 't' ? O_TRUNC : O_CREAT;
        if (mode == 'x') flags |= O_EXCL;
        int fd = open(path->data, flags | O_CLOEXEC, 0666);
        file = fd < 0 ? NULL : fdopen(fd, mode == 'o' ? "wb" : "r+b");
        if (!file && fd >= 0) close(fd);
    } else
#endif
    file = fopen(path->data, options);
    int code = errno;
    // POSIX can open a directory for reading. Inspect the opened descriptor
    // so a path replacement cannot change which object is validated.
    struct stat info;
    if (file && mode == 'r' && !fstat(fileno(file), &info) && S_ISDIR(info.st_mode)) {
        fclose(file);
        file = NULL;
        code = EISDIR;
    }
#endif
    if (!file && fault_tags) {
        if (code == ENOENT && (mode == 'r' || mode == 't')) runtime_fault(FAULT_NOT_FOUND, "File not found.");
        else if (code == EEXIST) runtime_fault(FAULT_IO, "File already exists.");
        else if (code == EACCES || code == EPERM || code == EISDIR)
            runtime_fault(FAULT_ACCESS, "File access denied.");
        else runtime_fault(FAULT_IO, "Cannot open file.");
    } else if (!file) {
        fprintf(stderr, "CSharpX runtime error: cannot open '%s' (errno %d)\n", path->data, code);
        terminate_runtime();
    }
    return file;
}

static FILE *open_file(const Text *path, char mode) {
    return open_binary(path, mode, 0);
}

// Scalar arrays may be proxies on a different private heap. Bulk I/O
// bypasses LLVM element loads so it must honor the same atomicity contract.
static Array *byte_storage(Array *array) {
    if (!array || array->rank != 1 || array->stride != 1 || array->layout)
        FAIL("expected a byte array");
#ifdef CSXX_TASKS
    return array_storage(array);
#else
    return array;
#endif
}

static int bytes_shared(Array *array) {
#ifdef CSXX_TASKS
    return atomic_load_explicit(&array->owners, memory_order_acquire) != 1;
#else
    (void)array;
    return 0;
#endif
}

// The compiler proved both ranges. A false result falls back to the
// scalar loop, so never speculate on a sequence of shared byte loads.
int32_t csxx_private_equal(Array *left, const unsigned char *a,
                           Array *right, const unsigned char *b, int32_t n) {
    return !bytes_shared(array_storage(left)) && !bytes_shared(array_storage(right))
        && !memcmp(a, b, (size_t)n);
}

// The view retains its original heap-local owner. A worker proxy and its
// backing array share the same stable payload, including after a handoff.
void *csxx_span_data(Array *owner) {
    Array *array = byte_storage(owner);
    return can_borrow(array) ? array->data : NULL;
}

// The byte array pool never owns a wide scalar payload. Preserve the
// local owner in the view and resolve its worker proxy exactly once.
void *csxx_span_words(Array *owner, int32_t width) {
    if (!owner || owner->rank != 1 || owner->layout || owner->stride != width ||
        (width != 4 && width != 8))
        FAIL("expected a scalar array with matching element size");
    return array_storage(owner)->data;
}

// The compiler checks both spans before obtaining the addresses. A null
// owner denotes local stack storage. Check sharing here because a worker
// can acquire the array after its view was constructed.
void csxx_span_move(Array *source, const unsigned char *src,
                    Array *target, unsigned char *dst, int32_t count) {
    if (!count || dst == src) return;
    Array *from = source ? byte_storage(source) : NULL;
    Array *to = target ? byte_storage(target) : NULL;
    if (!(from && bytes_shared(from)) && !(to && bytes_shared(to))) {
        memmove(dst, src, (size_t)count);
        return;
    }
    // Compare positions only within the same physical array. Multiple
    // worker proxies may point to it through distinct owner headers.
    int backwards = from == to && dst > src;
    for (int32_t i = 0; i < count; ++i) {
        int32_t k = backwards ? count - i - 1 : i;
        unsigned char b = __atomic_load_n(src + k, __ATOMIC_RELAXED);
        __atomic_store_n(dst + k, b, __ATOMIC_RELAXED);
    }
}

void csxx_span_fill(Array *target, unsigned char *dst, int32_t count, int32_t value) {
    if (!count) return;
    if (!target || !bytes_shared(byte_storage(target))) {
        memset(dst, value, (size_t)count);
        return;
    }
    for (int32_t i = 0; i < count; ++i)
        __atomic_store_n(dst + i, (unsigned char)value, __ATOMIC_RELAXED);
}

// Both views keep their owners alive, including when computing an out
// address triggers a collection. Shared arrays use atomic byte reads.
// An empty default span may have no address at all.
static int view_shared(Array *owner) {
#ifdef CSXX_TASKS
    return owner && bytes_shared(byte_storage(owner));
#else
    (void)owner;
    return 0;
#endif
}

// One vector compare produces 00/ff bytes. On little-endian hosts the
// first nonzero byte is the least significant set bit divided by eight.
// Unaligned loads never cross the end of the view. Keep the scalar path
// for shared storage, short tails and targets without a baseline vector ISA.
static int32_t scan_byte_range(const unsigned char *data, int32_t length,
                          unsigned char lo, unsigned char hi, int shared) {
    // Match byte IndexOfAnyInRange. An interval crossing 255 wraps
    // through zero on both the vector and scalar paths.
    int32_t i = 0;
    unsigned char width = (unsigned char)(hi - lo);
#if !defined(CSXX_SCALAR_SCAN) && (defined(__SSE2__) || defined(__ARM_NEON)) && \
    defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
    if (!shared) {
        typedef unsigned char lanes __attribute__((vector_size(16)));
        for (; length - i >= 16; i += 16) {
            lanes bytes;
            memcpy(&bytes, data + i, sizeof bytes);
            lanes matches = (lanes)((bytes - lo) <= width);
            uint64_t bits[2];
            memcpy(bits, &matches, sizeof bits);
            if (bits[0]) return i + __builtin_ctzll(bits[0]) / 8;
            if (bits[1]) return i + 8 + __builtin_ctzll(bits[1]) / 8;
        }
    }
#endif
    for (; i < length; i++)
        if ((unsigned char)(read_octet(data + i, shared) - lo) <= width) return i;
    return -1;
}

int32_t csxx_byte_range(Array *owner, const unsigned char *data, int32_t length,
                        int32_t lo, int32_t hi) {
    return scan_byte_range(data, length, (unsigned char)lo, (unsigned char)hi, view_shared(owner));
}

uint32_t csxx_xxh32(Array *owner, const unsigned char *data, int32_t length, uint32_t seed) {
    return hash_bytes(data, length, seed, view_shared(owner));
}

int32_t csxx_byte_index(Array *owner, const unsigned char *data, int32_t length, int32_t value) {
    if (!length) return -1;
    if (!view_shared(owner)) {
        const unsigned char *found = memchr(data, value, (size_t)length);
        return found ? (int32_t)(found - data) : -1;
    }
    for (int32_t i = 0; i < length; ++i)
        if (read_octet(data + i, 1) == value) return i;
    return -1;
}

// The caller checks for eight bytes before computing data. A concurrent
// reader or stream lease must retain byte-granular atomic accesses.
uint64_t csxx_read_u64le(Array *owner, const unsigned char *data) {
    if (view_shared(owner)) {
        uint64_t word = 0;
        for (int i = 0; i < 8; ++i)
            word |= (uint64_t)read_octet(data + i, 1) << (8 * i);
        return word;
    }
    uint64_t word;
    memcpy(&word, data, sizeof word);
#if defined(__BYTE_ORDER__) && __BYTE_ORDER__ == __ORDER_BIG_ENDIAN__
    word = __builtin_bswap64(word);
#endif
    return word;
}

// For 8..16 private bytes the two bounded words cover the whole range.
// Overlap is harmless for equality. memcpy permits unaligned addresses.
static int short_equal(const unsigned char *a, const unsigned char *b, size_t n) {
    uint64_t first, last, other_first, other_last;
    memcpy(&first, a, 8);
    memcpy(&last, a + (n - 8), 8);
    memcpy(&other_first, b, 8);
    memcpy(&other_last, b + (n - 8), 8);
    return ((first ^ other_first) | (last ^ other_last)) == 0;
}

int32_t csxx_byte_equal(Array *left, const unsigned char *a, int32_t n,
                        Array *right, const unsigned char *b, int32_t m) {
    if (n != m) return 0;
    if (!n || a == b) return 1;
    int x = view_shared(left), y = view_shared(right);
    if (!x && !y) {
        if (n >= 8 && n <= 16) return short_equal(a, b, (size_t)n);
        return memcmp(a, b, (size_t)n) == 0;
    }
    for (int32_t i = 0; i < n; ++i)
        if (read_octet(a + i, x) != read_octet(b + i, y)) return 0;
    return 1;
}

int64_t csxx_parse_utf8(Array *owner, const char *data, int32_t length, int32_t bits) {
    int64_t value;
    int status = parse_decimal(data, length, bits, &value, NULL, view_shared(owner));
    if (status == INTEGER_INVALID) runtime_fault(FAULT_FORMAT, "invalid integer");
    if (status == INTEGER_OVERFLOW) runtime_fault(FAULT_OVERFLOW, "integer out of range");
    return value;
}

int32_t csxx_try_utf8(Array *owner, const char *data, int32_t length, int32_t bits,
                      void *output, void *consumed) {
    int64_t value;
    int32_t count;
    int status = parse_decimal(data, length, bits, &value, consumed ? &count : NULL, view_shared(owner));
    store_integer(output, bits, value);
    if (consumed) store_integer(consumed, 32, count);
    return status == INTEGER_OK;
}

static void load_bytes(unsigned char *dest, Array *src, size_t offset, size_t n) {
    if (!bytes_shared(src)) {
        memcpy(dest, src->data + offset, n);
        return;
    }
    for (size_t i = 0; i < n; ++i)
        dest[i] = __atomic_load_n(src->data + offset + i, __ATOMIC_RELAXED);
}

#ifdef CSXX_TASKS
int32_t csxx_cancelled(void *value);
static int file_cancelled(void *token) { return token && csxx_cancelled(token); }
#else
static int file_cancelled(void *token) { (void)token; return 0; }
#endif

enum { FILE_CHUNK = 16384 };

// A positive regular file size lets the worker fill the final managed
// array directly. Pipes and virtual files may report zero and still yield
// data, so they keep the incremental path.
static int64_t binary_size(FILE *file) {
#ifdef _WIN32
    struct _stat64 info;
    if (_fstat64(_fileno(file), &info) || (info.st_mode & _S_IFMT) != _S_IFREG) return 0;
#else
    struct stat info;
    if (fstat(fileno(file), &info) || !S_ISREG(info.st_mode)) return 0;
#endif
    return info.st_size;
}

static Array *read_sized_bytes(FILE *file, int64_t size, void *token) {
    if (size > INT32_MAX) {
        fclose(file);
        runtime_fault(FAULT_IO, "file too large");
        return NULL;
    }
    Array *result = csxx_array((int32_t)size, 1, NULL);
    size_t offset = 0;
    while (offset < (size_t)size && !file_cancelled(token)) {
        size_t left = (size_t)size - offset;
        size_t n = fread(result->data + offset, 1, left < FILE_CHUNK ? left : FILE_CHUNK, file);
        if (!n) break;
        offset += n;
    }
    int failed = ferror(file);
    failed |= fclose(file) != 0;
    if (failed || (offset != (size_t)size && !file_cancelled(token))) {
        runtime_fault(FAULT_IO, "incomplete file read");
        return NULL;
    }
    return file_cancelled(token) ? NULL : result;
}

// The text and binary overloads share all size and cancellation checks.
// Read the original bytes before deciding whether to validate or strip a BOM.
static void *read_contents(FILE *file, void *token, int binary) {
    if (binary) {
        int64_t size = binary_size(file);
        if (size > 0) return read_sized_bytes(file, size, token);
    }
    Buffer buf = {0};
    char chunk[FILE_CHUNK];
    int too_large = 0;
    while (!file_cancelled(token)) {
        size_t n = fread(chunk, 1, sizeof chunk, file);
        if (!n) break;
        if (n > INT32_MAX - buf.size) {
            too_large = 1;
            break;
        }
        append_bytes(&buf, chunk, n);
    }
    int failed = ferror(file);
    failed |= fclose(file) != 0;
    void *result = NULL;
    if (failed || too_large) {
        runtime_fault(FAULT_IO, too_large ? "file too large" : "file read failed");
    } else if (!file_cancelled(token)) {
        if (binary) {
            Array *array = csxx_array((int32_t)buf.size, 1, NULL);
            if (buf.size) memcpy(array->data, buf.data, buf.size);
            result = array;
        } else {
            size_t bom = buf.size >= 3 && !memcmp(buf.data, "\xEF\xBB\xBF", 3) ? 3 : 0;
            result = decode_utf8(bom ? buf.data + bom : buf.data, (int64_t)(buf.size - bom), !fault_tags);
            if (!result) runtime_fault(FAULT_IO, "invalid UTF-8 file contents");
        }
    }
    free(buf.data);
    return result;
}

void *csxx_read_file(void *path) {
    FILE *file = open_file(path, 'r');
    return file ? read_contents(file, NULL, 0) : NULL;
}

void *csxx_read_bytes(void *path) {
    FILE *file = open_file(path, 'r');
    return file ? read_contents(file, NULL, 1) : NULL;
}

static int write_bytes(FILE *file, Array *src, size_t offset, size_t count, void *token) {
    unsigned char block[FILE_CHUNK];
    while (count && !file_cancelled(token)) {
        size_t n = count < sizeof block ? count : sizeof block;
        const unsigned char *part = src->data + offset;
        if (bytes_shared(src)) {
            load_bytes(block, src, offset, n);
            part = block;
        }
        if (fwrite(part, 1, n, file) != n) return 0;
        offset += n;
        count -= n;
    }
    return 1;
}

void csxx_write_bytes(void *path, void *contents) {
    if (!contents) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null byte array");
        return;
    }
    Array *data = byte_storage(contents);
    if (!can_borrow(data)) return;
    FILE *file = open_file(path, 'w');
    if (!file) return;
    int ok = write_bytes(file, data, 0, (size_t)data->length, NULL);
    if (fclose(file) || !ok) runtime_fault(FAULT_IO, "file write failed");
}

void csxx_write_file(void *path, void *contents, int32_t append) {
    FILE *file = open_file(path, append ? 'a' : 'w');
    if (!file) return;
    int ok = write_text(file, contents);
    if (fclose(file) || !ok) runtime_fault(FAULT_IO, "file write failed");
}
