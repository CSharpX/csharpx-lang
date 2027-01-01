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
#if defined(_WIN32) && !defined(_CRT_RAND_S)
#define _CRT_RAND_S
#endif
#if defined(_MSC_VER) && !defined(_CRT_SECURE_NO_WARNINGS)
#define _CRT_SECURE_NO_WARNINGS
#endif
#ifndef CSXX_WASM_FREESTANDING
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
#ifndef __wasm__
#include <dirent.h>
#endif
#if defined(CSXX_TASKS) || defined(CSXX_QUEUE)
#include <pthread.h>
#endif
#endif
#endif

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#if defined(CSXX_LISTENER) || defined(CSXX_POSTGRES) || defined(CSXX_OS_SYS)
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

#ifdef CSXX_FUZZ
void csxx_fuzz_report_crash(const char *reason);
#endif

static _Noreturn void terminate_runtime(void) {
#ifdef CSXX_FUZZ
    csxx_fuzz_report_crash("runtime fault");
#endif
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
       GC_STREAM, GC_SHARED, GC_QUEUE, GC_SQLITE, GC_POSTGRES,
       GC_NATIVE_TRANSFER, GC_NATIVE_CLAIMED };
typedef struct Object {
    struct Object *next, *pending;
    uint64_t size;
    uint16_t kind;
    uint8_t marked, traced;
    uint32_t identity;
} Object;

static void free_exception_trace(uint32_t id);
static void clear_all_traces(void);

typedef struct {
    Object object;
    int32_t length;
    // A vector needs no row count. Only the backing array owns pool state.
    union { int32_t rows; int32_t pool_state; };
    // The compiler and runtime already use signed i32 element counts.
    // Split the old stride word without moving the layout or payload.
    uint32_t stride;
    uint32_t element_tag;
    const int64_t *layout; // Count followed by byte offsets of managed fields.
    int32_t columns, rank;
#if defined(CSXX_TASKS) || defined(CSXX_ARRAY_VIEWS)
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

#ifdef CSXX_NATIVE_TRANSFERS
static void release_native_payload(int kind, const unsigned char *data);
#endif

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

#if UINTPTR_MAX == UINT64_MAX
_Static_assert(offsetof(Array, pool_state) == 36, "LLVM array pool state ABI mismatch");
_Static_assert(offsetof(Array, length) == 32, "LLVM array length ABI mismatch");
#if !defined(CSXX_TASKS) && !defined(CSXX_ARRAY_VIEWS)
_Static_assert(offsetof(Array, data) == 64, "LLVM scalar array ABI mismatch");
#else
_Static_assert(offsetof(Array, storage) == 64, "LLVM array storage ABI mismatch");
_Static_assert(offsetof(Array, data) == 80, "LLVM worker array ABI mismatch");
#endif
_Static_assert(offsetof(Text, data) == 40, "LLVM text literal ABI mismatch");
_Static_assert(offsetof(Instance, class_tag) == 40, "LLVM class tag ABI mismatch");
_Static_assert(offsetof(Instance, data) == 48, "LLVM instance ABI mismatch");
_Static_assert(offsetof(Frame, roots) == 16, "LLVM root frame ABI mismatch");
#else
_Static_assert(offsetof(Text, data) == 32, "LLVM 32-bit text literal ABI mismatch");
_Static_assert(offsetof(Instance, data) == 40, "LLVM 32-bit instance ABI mismatch");
_Static_assert(offsetof(Frame, roots) == 8, "LLVM 32-bit root frame ABI mismatch");
#endif

static _Thread_local Object *heap, *pending;
// Managed thread statics belong to the active heap. The TLS key distinguishes
// two workers on which the same coroutine might execute. A cell never moves,
// so a byref to its data stays valid even when another field is initialized.
typedef struct ThreadSlot {
    struct ThreadSlot *next;
    const void *key;
    const int64_t *layout;
    _Alignas(max_align_t) unsigned char data[];
} ThreadSlot;
static _Thread_local ThreadSlot *thread_slots;

// A native pointer is not a GC root. The delegate may only be dereferenced
// while its owning logical heap is active. A callback on a foreign thread
// must never resolve to a different live object using the same slot.
#ifdef CSXX_FFI
typedef struct DelegateSlot {
    struct DelegateSlot *next;
    Object *target;
    const void *entry;
    const void *table;
    unsigned char *claim;
} DelegateSlot;
static _Thread_local DelegateSlot *delegate_slots;

static void prune_delegates(int all) {
    DelegateSlot **link = &delegate_slots;
    while (*link) {
        DelegateSlot *slot = *link;
        if (all || !slot->target->marked) {
            *link = slot->next;
            __atomic_clear(slot->claim, __ATOMIC_RELEASE);
            free(slot);
        } else {
            link = &slot->next;
        }
    }
}
#endif

void csxx_keep_alive(const void *reference) {
    const void *volatile live = reference;
    (void)live;
}

// This is an address computation in the IR. It must not run a GC safepoint.
void *csxx_gc_thread_slot(const void *key, int64_t size, const int64_t *layout) {
    for (ThreadSlot *slot = thread_slots; slot; slot = slot->next) {
        if (slot->key == key) return slot->data;
    }
    if (size <= 0 || (uint64_t)size > SIZE_MAX - sizeof(ThreadSlot)) FAIL("invalid TLS size");
    ThreadSlot *slot = calloc(1, sizeof(ThreadSlot) + (size_t)size);
    if (!slot) FAIL("out of memory");
    slot->key = key;
    slot->layout = layout;
    slot->next = thread_slots;
    thread_slots = slot;
    return slot->data;
}

static void clear_thread_slots(void) {
#ifdef CSXX_FFI
    prune_delegates(1);
#endif
    while (thread_slots) {
        ThreadSlot *slot = thread_slots;
        thread_slots = slot->next;
        free(slot);
    }
}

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
#elif defined(__wasm__)
    return 0;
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
static void shutdown_tasks(void);
#else
static uint32_t next_identity;
static uint32_t identity_hash(void) { return ++next_identity; }
#endif

#if defined(CSXX_TASKS) || defined(CSXX_ARRAY_VIEWS)
static Array *array_storage(Array *a) {
    return a && a->storage ? a->storage : a;
}
int32_t csxx_array_equal(void *a, void *b) {
    // A worker retains the originating header identity. Two independent
    // linear views of the same storage have distinct header identities.
    return a == b || (a && b && ((Array *)a)->object.identity == ((Array *)b)->object.identity &&
                      array_storage(a) == array_storage(b));
}
#else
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
        if (object->traced) {
            free_exception_trace(object->identity);
            object->traced = 0;
        }
#ifdef CSXX_QUEUE
        if (object->kind == GC_QUEUE) release_queue(object);
#endif
#ifdef CSXX_NATIVE_TRANSFERS
        if (object->kind == GC_NATIVE_TRANSFER) {
            Instance *box = (Instance *)object;
            release_native_payload((int)box->class_tag, box->data);
        }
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
#if defined(CSXX_TASKS) || defined(CSXX_ARRAY_VIEWS)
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
#if defined(CSXX_TASKS) || defined(CSXX_ARRAY_VIEWS)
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
    if (object->traced) {
        free_exception_trace(object->identity);
        object->traced = 0;
    }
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
    clear_thread_slots();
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
    clear_all_traces();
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
    for (ThreadSlot *slot = thread_slots; slot; slot = slot->next) {
        slots += (size_t)slot->layout[0];
        mark_fields(slot->data, slot->layout);
    }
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
#ifdef CSXX_FFI
    // Clear weak native entry points before any object is freed or recycled.
    if (delegate_slots) prune_delegates(0);
#endif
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

// Ordinary managed classes share the Instance prefix, including resource
// wrappers. Strings, arrays and tasks do not. A boxed value has a negative
// tag below -2, assigned per exact closed type by the compiler.
uint64_t csxx_object_tag(const Object *value) {
    if (!value) return 0;
    switch (value->kind) {
        case GC_LITERAL: case GC_STRING: return UINT64_MAX;
        case GC_ARRAY: return UINT64_MAX - 1;
        case GC_TASK: return 0;
        default: return ((const Instance *)value)->class_tag;
    }
}

// Mirrored by NATIVE_FAULTS in src/llvm/faults.rs. The immutable table
// is installed by main before any worker starts. A bare runtime or program
// without a handler retains the original process-level diagnostics.
typedef enum {
    FAULT_NULL, FAULT_INDEX, FAULT_OVERFLOW, FAULT_RANGE, FAULT_FORMAT,
    FAULT_NULL_ARGUMENT, FAULT_ARGUMENT, FAULT_IO, FAULT_NOT_FOUND, FAULT_ACCESS,
    FAULT_DISPOSED, FAULT_DLL_NOT_FOUND, FAULT_ENTRY_NOT_FOUND, FAULT_COUNT
} FaultKind;

static const uint64_t *fault_tags;
static const int64_t fault_layout[] = {1, 0};
static const char *const *class_names;
static uint64_t class_name_count;

void csxx_enable_faults(const uint64_t *tags, int32_t count) {
    if (!tags || count != FAULT_COUNT) FAIL("invalid runtime fault table");
    fault_tags = tags;
}

void csxx_enable_classes(const char *const *names, uint64_t count) {
    class_names = names;
    class_name_count = count;
}

typedef struct TraceNode {
    struct TraceNode *next;
    uint32_t id, frames;
    size_t len, cap;
    char *text;
    const char *last_frame;
} TraceNode;

static struct {
    volatile char lock;
    TraceNode *buckets[64];
} trace_table;

static void lock_traces(void) {
    while (__atomic_test_and_set(&trace_table.lock, __ATOMIC_ACQUIRE)) {}
}

static void unlock_traces(void) {
    __atomic_clear(&trace_table.lock, __ATOMIC_RELEASE);
}

static uint32_t identity_hash(void);

void csxx_record_frame(const char *frame, int32_t reset) {
    Instance *ex = csxx_pending;
    if (!ex || !frame || !*frame) return;
    if (!ex->object.identity) ex->object.identity = identity_hash();
    uint32_t id = ex->object.identity;
    size_t add = strlen(frame);
    lock_traces();
    TraceNode *node = trace_table.buckets[id & 63];
    while (node && node->id != id) node = node->next;
    if (!node) {
        node = calloc(1, sizeof(TraceNode));
        if (!node) {
            unlock_traces();
            return;
        }
        node->id = id;
        node->next = trace_table.buckets[id & 63];
        trace_table.buckets[id & 63] = node;
    } else if (reset) {
        node->len = 0;
        node->frames = 0;
        node->last_frame = NULL;
    }
    ex->object.traced = 1;
    if (node->frames >= 64 || node->last_frame == frame) {
        unlock_traces();
        return;
    }
    size_t sep = node->len ? 1 : 0;
    if (node->len + sep + add + 1 > node->cap) {
        size_t cap = node->cap ? node->cap * 2 : 256;
        while (cap < node->len + sep + add + 1) cap *= 2;
        char *buf = realloc(node->text, cap);
        if (!buf) {
            unlock_traces();
            return;
        }
        node->text = buf;
        node->cap = cap;
    }
    if (sep) node->text[node->len++] = '\n';
    memcpy(node->text + node->len, frame, add);
    node->len += add;
    node->text[node->len] = '\0';
    node->frames++;
    node->last_frame = frame;
    unlock_traces();
}

static size_t copy_exception_trace(const Instance *ex, char **out) {
    *out = NULL;
    if (!ex || !ex->object.traced || !ex->object.identity) return 0;
    uint32_t id = ex->object.identity;
    size_t len = 0;
    lock_traces();
    TraceNode *node = trace_table.buckets[id & 63];
    while (node && node->id != id) node = node->next;
    if (node && node->len) {
        char *copy = malloc(node->len);
        if (copy) {
            memcpy(copy, node->text, node->len);
            *out = copy;
            len = node->len;
        }
    }
    unlock_traces();
    return len;
}

static void free_exception_trace(uint32_t id) {
    if (!id) return;
    lock_traces();
    TraceNode **link = &trace_table.buckets[id & 63];
    TraceNode *found = NULL;
    while (*link) {
        if ((*link)->id == id) {
            found = *link;
            *link = found->next;
            break;
        }
        link = &(*link)->next;
    }
    unlock_traces();
    if (found) {
        free(found->text);
        free(found);
    }
}

static void clear_all_traces(void) {
    lock_traces();
    for (int i = 0; i < 64; ++i) {
        TraceNode *node = trace_table.buckets[i];
        trace_table.buckets[i] = NULL;
        while (node) {
            TraceNode *next = node->next;
            free(node->text);
            free(node);
            node = next;
        }
    }
    unlock_traces();
}

void csxx_raise(uint64_t tag, void *message) {
    // Runtime exception classes add no fields to Exception.Message.
    // Allocation cannot poll here. The next safepoint traces csxx_pending.
    Instance *exception = csxx_object(sizeof message, fault_layout, tag);
    memcpy(exception->data, &message, sizeof message);
    csxx_pending = exception;
}

void *csxx_string(const char *data, int64_t size);
typedef struct {
    void *message;
    int32_t hresult;
} CsxxComExceptionPayload;

void csxx_raise_com(uint64_t com_tag, int32_t hr) {
    char msg_buf[128];
    uint32_t uhr = (uint32_t)hr;
    switch (uhr) {
        case 0x80004002u:
            snprintf(msg_buf, sizeof msg_buf, "No such interface supported (0x%08X)", uhr);
            break;
        case 0x80004003u:
            snprintf(msg_buf, sizeof msg_buf, "Invalid pointer (0x%08X)", uhr);
            break;
        case 0x80004005u:
            snprintf(msg_buf, sizeof msg_buf, "Unspecified COM error (0x%08X)", uhr);
            break;
        case 0x80040154u:
            snprintf(msg_buf, sizeof msg_buf, "Class not registered (0x%08X)", uhr);
            break;
        case 0x80070005u:
            snprintf(msg_buf, sizeof msg_buf, "Access is denied (0x%08X)", uhr);
            break;
        case 0x80070057u:
            snprintf(msg_buf, sizeof msg_buf, "The parameter is incorrect (0x%08X)", uhr);
            break;
        case 0x80131527u:
            snprintf(msg_buf, sizeof msg_buf,
                     "COM object that has been separated from its underlying RCW cannot be used (0x%08X)", uhr);
            break;
        default:
            snprintf(msg_buf, sizeof msg_buf, "Exception from HRESULT: 0x%08X", uhr);
            break;
    }
    void *msg_text = csxx_string(msg_buf, (int64_t)strlen(msg_buf));
    CsxxComExceptionPayload payload;
    memset(&payload, 0, sizeof payload);
    payload.message = msg_text;
    payload.hresult = hr;
    Instance *exception = csxx_object(sizeof payload, fault_layout, com_tag);
    memcpy(exception->data, &payload, sizeof payload);
    csxx_pending = exception;
}

static void runtime_fault(FaultKind kind, const char *reason) {
    if (!fault_tags) {
        fputs("CSharpX runtime error: ", stderr);
        csxx_fail(reason);
    }
    csxx_raise(fault_tags[kind], csxx_string(reason, (int64_t)strlen(reason)));
}

static Array *array_with_trailer(int32_t length, int64_t element_size, const int64_t *layout,
                                 int mode, size_t trailer) {
    if (length < 0) {
        runtime_fault(FAULT_OVERFLOW, "negative array length");
        return NULL;
    }
    if (element_size <= 0 || element_size > UINT32_MAX ||
        (size_t)length > (SIZE_MAX - sizeof(Array) - trailer) / (size_t)element_size)
        FAIL("invalid array size");
    Array *array = allocate_storage(sizeof(Array) + (size_t)length * (size_t)element_size + trailer,
                                    GC_ARRAY, mode);
    array->length = length;
    array->rank = 1;
    array->stride = (uint32_t)element_size;
    array->element_tag = 0;
    array->layout = layout;
#if defined(CSXX_TASKS) || defined(CSXX_ARRAY_VIEWS)
    atomic_init(&array->owners, 1);
#endif
    return array;
}

static Array *new_array(int32_t length, int64_t element_size, const int64_t *layout, int mode) {
    return array_with_trailer(length, element_size, layout, mode, 0);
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

// Ranks above two store immutable extents after the last element, outside
// the GC-scanned range. A byte array may leave this trailer unaligned.
// Scalar worker proxies must read the backing array, not the proxy header.
static unsigned char *array_extents(Array *array) {
    return array_storage(array)->data + (size_t)array->length * (size_t)array->stride;
}

void *csxx_rectangular(int32_t rank, const int32_t *shape, int64_t stride, const int64_t *layout) {
    if (rank < 3 || rank > 32) FAIL("invalid rectangular array rank");
    int32_t count = 1;
    for (int32_t i = 0; i < rank; ++i) {
        if (shape[i] < 0) {
            runtime_fault(FAULT_OVERFLOW, "negative array length");
            return NULL;
        }
        if (!shape[i]) count = 0;
    }
    if (count) {
        for (int32_t i = 0; i < rank; ++i) {
            if (shape[i] > INT32_MAX / count) {
                runtime_fault(FAULT_OVERFLOW, "array length overflow");
                return NULL;
            }
            count *= shape[i];
        }
    }
    size_t bytes = (size_t)rank * sizeof(int32_t);
    Array *array = array_with_trailer(count, stride, layout, ZEROED, bytes);
    array->rank = rank;
    memcpy(array_extents(array), shape, bytes);
    return array;
}

// Exact conversions only. The first erasure publishes the concrete static
// element type, including for arrays originating in a runtime helper. The
// backing array is shared by all scalar aliases in worker threads.
void *csxx_erase_array(Array *array, uint32_t tag) {
    if (!array) return NULL;
    Array *storage = array_storage(array);
    uint32_t expected = 0;
    if (!tag || (!__atomic_compare_exchange_n(&storage->element_tag, &expected, tag, 0,
                                                __ATOMIC_RELAXED, __ATOMIC_RELAXED) &&
                 ((expected ^ tag) & UINT32_C(0x7fffffff))))
        FAIL("conflicting array element identities");
    return array;
}

void *csxx_try_array(Array *array, uint32_t tag, int32_t rank) {
    if (!array || array->object.kind != GC_ARRAY || array->rank != rank || !tag) return NULL;
    Array *storage = array_storage(array);
    uint32_t stored = __atomic_load_n(&storage->element_tag, __ATOMIC_RELAXED);
    return ((stored ^ tag) & UINT32_C(0x7fffffff)) == 0 ? array : NULL;
}

#ifdef CSXX_ARRAY_VIEWS
// Only reference-free payloads with an exact element tag are eligible. A new heap-local
// vector header owns one reference to the physical backing allocation.
// No dimensions or element types on existing arrays are modified.
void *csxx_flat_array_view(Array *source, uint32_t tag, int64_t stride) {
    if (!source || !tag || source->layout || source->stride != stride) return NULL;
    Array *storage = array_storage(source);
    if (__atomic_load_n(&storage->element_tag, __ATOMIC_RELAXED) != tag) return NULL;
    if (source->rank == 1) return source;
    Array *view = allocate(sizeof(Array), GC_ARRAY);
    view->length = source->length;
    view->rank = 1;
    view->stride = source->stride;
    view->storage = storage;
    atomic_fetch_add_explicit(&storage->owners, 1, memory_order_relaxed);
    return view;
}
#endif

void *csxx_rectangular_copy(Array *source, Array *lengths, int64_t stride,
                            const int64_t *layout, uint32_t tag) {
    if (!lengths) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null array lengths");
        return NULL;
    }
    if (lengths->rank != 1 || lengths->stride != sizeof(int32_t)) FAIL("invalid array lengths");
    int32_t rank = lengths->length;
    if (rank < 1 || rank > 32) {
        runtime_fault(FAULT_ARGUMENT, "expected one to 32 dimensions");
        return NULL;
    }
    int32_t shape[32];
    memcpy(shape, array_storage(lengths)->data, (size_t)rank * sizeof(int32_t));
    int32_t count = 1;
    for (int32_t i = 0; i < rank; ++i) {
        if (shape[i] < 0) {
            runtime_fault(FAULT_RANGE, "negative array length");
            return NULL;
        }
        if (shape[i] == 0) count = 0;
    }
    if (source) {
        if (source->rank != 1 || source->stride != stride) FAIL("invalid copy source");
        if (!can_borrow(array_storage(source))) return NULL;
        for (int32_t i = 0; count && i < rank; ++i) {
            if (shape[i] > INT32_MAX / count) {
                runtime_fault(FAULT_OVERFLOW, "array length overflow");
                return NULL;
            }
            count *= shape[i];
        }
        if (source->length != count) {
            runtime_fault(FAULT_ARGUMENT, "array shape does not match the source");
            return NULL;
        }
    }
    Array *array = rank == 1 ? csxx_array(shape[0], stride, layout)
        : rank == 2 ? csxx_matrix(shape[0], shape[1], stride, layout)
        : csxx_rectangular(rank, shape, stride, layout);
    if (!array) return NULL;
    if (source && count)
        memcpy(array->data, array_storage(source)->data, (size_t)count * (size_t)stride);
    return csxx_erase_array(array, tag);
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
    if (rank > 2) {
        int32_t extent;
        memcpy(&extent, array_extents(array) + (size_t)axis * sizeof extent, sizeof extent);
        return extent;
    }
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
    array = array_storage(array);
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

void *csxx_at_rank(void *value, int32_t rank, const int32_t *indices, int64_t stride) {
    Array *array = value;
    if (!array) {
        runtime_fault(FAULT_NULL, "null array reference");
        return NULL;
    }
    if (rank < 3 || rank > 32 || array->rank != rank) FAIL("array rank mismatch");
    // A zero extent can follow an arbitrarily large prefix. Short-circuit
    // empty shapes before computing any partial products.
    if (array->length == 0) {
        runtime_fault(FAULT_INDEX, "empty array");
        return NULL;
    }
    const unsigned char *dims = array_extents(array);
    int32_t offset = 0;
    for (int32_t i = 0; i < rank; ++i) {
        int32_t extent;
        memcpy(&extent, dims + (size_t)i * sizeof extent, sizeof extent);
        if ((uint32_t)indices[i] >= (uint32_t)extent) {
            runtime_fault(FAULT_INDEX, "array index out of bounds");
            return NULL;
        }
        offset = offset * extent + indices[i];
    }
    return csxx_at(array, offset, stride);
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

void *csxx_encode_utf8(void *value) {
    Text *text = value;
    if (!text) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null string reference");
        return NULL;
    }
    Array *arr = csxx_array(text->bytes, 1, NULL);
    if (!arr) return NULL;
    if (text->bytes) memcpy(arr->data, text->data, (size_t)text->bytes);
    return arr;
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
    // Narrow signed integers print only their original width in hexadecimal.
    uint64_t raw = bits == 108 ? (uint8_t)value
                 : bits == 16  ? (uint16_t)value
                 : bits == 32  ? (uint32_t)value
                 : (uint64_t)value;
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

// Every finite nonzero Half/BFloat16, including its subnormals, is
// normal in binary64. Avoid frexp/ldexp/log10 (unavailable in freestanding
// Wasm) and work directly with the exponent of the exact widening.
static int reduced_exponent(double value, int *power) {
    uint64_t bits;
    memcpy(&bits, &value, sizeof bits);
    *power = (bits << 12) == 0;
    return (int)((bits >> 52) & 2047u) - 1023;
}

// The reduced value was already widened exactly by the caller. A decimal
// rounds back into its interval between the two neighboring midpoints.
// Powers of two have half the spacing on the low side, except at emin.
static int roundtrips_reduced(double value, double candidate, int kind) {
    if (value == candidate) return 1;
    if (value == 0.0) return 0;
    const int fraction = kind == 2 ? 10 : 7;
    const int emin = kind == 2 ? -14 : -126;
    int power;
    const double magnitude = fabs(value);
    const int exponent = reduced_exponent(value, &power);
    const int spacing = (exponent < emin ? emin : exponent) - fraction;
    const uint64_t bits = (uint64_t)(spacing + 1023) << 52;
    double ulp;
    memcpy(&ulp, &bits, sizeof ulp);
    const double delta = fabs(candidate) - magnitude;
    const double limit = power && exponent > emin && delta < 0 ? ulp*0.25 : ulp*0.5;
    return fabs(delta) < limit || (fabs(delta) == limit && !((uint32_t)(magnitude/ulp) & 1u));
}

// C programs start in the "C" locale. Find a precision that round-trips the
// original type, keeping fixed-point notation for small integral powers of ten.
// kind 0 = double, 1 = float, 2 = Half, 3 = BFloat16.
void *csxx_from_double(double value, int32_t kind) {
    if (kind == 1) value = (float)value;
    if (isnan(value)) return csxx_string("NaN", 3);
    if (isinf(value))
        return value < 0 ? csxx_string("-Infinity", 9) : csxx_string("Infinity", 8);
    char number[64];
    int max_digits = kind == 3 ? 4 : kind == 2 ? 5 : kind == 1 ? 9 : 17;
    for (int digits = 1; digits <= max_digits; ++digits) {
        int length = snprintf(number, sizeof number, "%.*G", digits, value);
        if (length < 0 || (size_t)length >= sizeof number) FAIL("cannot format number");
        double parsed = kind == 1 ? (double)strtof(number, NULL) : strtod(number, NULL);
        if (kind < 2 && parsed != value) continue;
        if (kind >= 2 && !roundtrips_reduced(value, parsed, kind)) {
            // At an exact power of two the lower interval can be too
            // small for the nearest decimal, but the next higher decimal
            // still fits the upper interval (e.g. 0.015625 -> 0.01563).
            int power;
            int exponent = reduced_exponent(value, &power);
            if (fabs(parsed) >= fabs(value) || !power) continue;
            char step[32];
            // For an exact binary power, log10(|value|) = exponent * log10(2).
            int decimal = (int)floor(exponent * 0.3010299956639812);
            snprintf(step, sizeof step, "1e%d", decimal - digits + 1);
            double higher = parsed + copysign(strtod(step, NULL), value);
            length = snprintf(number, sizeof number, "%.*G", digits, higher);
            if (length < 0 || (size_t)length >= sizeof number) FAIL("cannot format number");
            parsed = strtod(number, NULL);
            if (!roundtrips_reduced(value, parsed, kind)) continue;
        }
        char *exp = strchr(number, 'E');
        if (exp && exp[1] == '+' && atoi(exp + 2) < max_digits) {
            if (kind < 2) continue;
            length = snprintf(number, sizeof number, "%.0f", parsed);
            if (length < 0 || (size_t)length >= sizeof number) FAIL("cannot format number");
        }
        return csxx_string(number, length);
    }
    FAIL("cannot round-trip number");
}

void *csxx_format_double(double value, int32_t single, void *format) {
    Text *spec = format;
    if (!spec || !spec->bytes || ((spec->data[0] == 'G' || spec->data[0] == 'g') && spec->bytes == 1))
        return csxx_from_double(value, single);
    char kind = spec->data[0];
    int grouped = kind == 'N' || kind == 'n';
    int fixed = kind == 'F' || kind == 'f';
    int precision = number_precision(spec, 2);
    if ((!grouped && !fixed) || precision < 0) {
        runtime_fault(FAULT_FORMAT, "expected N or F with precision from 0 to 99");
        return NULL;
    }
    if (!isfinite(value)) return csxx_from_double(value, single);
    // One sign, 309 whole digits, one decimal point, 99 places and a sentinel.
    char number[1 + (DBL_MAX_10_EXP + 1) + 1 + 99 + 1];
    // Native callers can change this thread's rounding mode. Keep N/F formatting
    // ties-to-even and restore the caller's mode before any allocation or fault.
    int mode = fegetround();
    if (mode < 0 || (mode != FE_TONEAREST && fesetround(FE_TONEAREST)))
        FAIL("cannot select nearest rounding");
    int n = snprintf(number, sizeof number, "%.*f", precision, value);
    if (mode != FE_TONEAREST && fesetround(mode))
        FAIL("cannot restore rounding mode");
    if (n <= precision || (size_t)n >= sizeof number) FAIL("cannot format number");
    if (fixed) return csxx_string(number, n);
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
    if (!data || length <= 0 ||
        (bits != 8 && bits != 108 && bits != 16 && bits != -16 &&
         bits != 32 && bits != 64 && bits != -32 && bits != -64))
        return INTEGER_INVALID;
    const unsigned char *p = (const unsigned char *)data;
    const unsigned char *end = p + length;
    // At most nine positive digits fit 32/64-bit targets. Narrow targets check bounds.
    if (!shared && (consumed || length <= 9)) {
        uint32_t value = 0;
        const unsigned char *cursor = p, *limit = length > 9 ? p + 9 : end;
        if (length >= 8) cursor += packed_prefix(cursor, &value);
        while (cursor < limit && (unsigned)(*cursor - '0') < 10)
            value = value * 10 + (*cursor++ - '0');
        if (cursor == end || (consumed && cursor != p && (unsigned)(*cursor - '0') >= 10)) {
            if ((bits == 8 && value > UINT8_MAX) ||
                (bits == 108 && value > INT8_MAX) ||
                (bits == 16 && value > INT16_MAX) ||
                (bits == -16 && value > UINT16_MAX))
                return INTEGER_OVERFLOW;
            *result = value;
            if (consumed) *consumed = (int32_t)(cursor - p);
            return INTEGER_OK;
        }
    }
    if (!consumed) {
        while (p < end && number_space(read_octet(p, shared))) ++p;
    }
    int negative = 0;
    if (p < end && (!consumed || bits == 108 || bits == 16 || bits == 32 || bits == 64)) {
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
        limit = negative ? 0
              : bits == 8 ? UINT8_MAX
              : bits == -16 ? UINT16_MAX
              : bits == -32 ? UINT32_MAX
              : UINT64_MAX;
    else
        limit = (uint64_t)(bits == 108 ? INT8_MAX
                         : bits == 16 ? INT16_MAX
                         : bits == 32 ? INT32_MAX
                         : INT64_MAX) + negative;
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
    if (length > 0 && length <= 9 && (bits == 32 || bits == -32 || bits == 64 || bits == -64)) {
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
    if (bits == 8 || bits == 108) {
        uint8_t narrow = (uint8_t)number;
#ifdef CSXX_TASKS
        atomic_store_explicit((_Atomic uint8_t *)out_storage, narrow, memory_order_relaxed);
#else
        memcpy(out_storage, &narrow, sizeof narrow);
#endif
    } else if (bits == 16 || bits == -16) {
        uint16_t narrow = (uint16_t)number;
#ifdef CSXX_TASKS
        atomic_store_explicit((_Atomic uint16_t *)out_storage, narrow, memory_order_relaxed);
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

int32_t csxx_try_parse_double(void *value, int32_t single, void *out_storage) {
    Text *text = value;
    if (!c_string(text)) goto fail;
    const char *s = text->data;
    while (isspace((unsigned char)*s)) ++s;
    if (*s == '+' || *s == '-') ++s;
    if ((*s == '0' && (s[1] == 'x' || s[1] == 'X')) ||
        (isalpha((unsigned char)*s) && !number_word(s, "nan") && !number_word(s, "infinity")))
        goto fail;
    char *end;
    if (single) {
        float f = strtof(text->data, &end);
        if (end == text->data || !end_of_number(end)) goto fail;
        memcpy(out_storage, &f, sizeof f);
    } else {
        double d = strtod(text->data, &end);
        if (end == text->data || !end_of_number(end)) goto fail;
        memcpy(out_storage, &d, sizeof d);
    }
    return 1;
fail:
    memset(out_storage, 0, single ? sizeof(float) : sizeof(double));
    return 0;
}

static int ascii_eq_ignore_case(const char *a, const char *b, int32_t n) {
    for (int32_t k = 0; k < n; ++k) {
        unsigned char ca = (unsigned char)a[k];
        unsigned char cb = (unsigned char)b[k];
        if (ca >= 'A' && ca <= 'Z') ca = (unsigned char)(ca + ('a' - 'A'));
        if (cb >= 'A' && cb <= 'Z') cb = (unsigned char)(cb + ('a' - 'A'));
        if (ca != cb) return 0;
    }
    return 1;
}

static int parse_bool_bytes(Text *text, int *out) {
    if (!text) return -1;
    int32_t i = 0, j = text->bytes;
    while (i < j && number_space((unsigned char)text->data[i])) ++i;
    while (j > i && number_space((unsigned char)text->data[j - 1])) --j;
    int32_t len = j - i;
    if (len == 4 && ascii_eq_ignore_case(text->data + i, "true", 4)) {
        *out = 1;
        return 1;
    }
    if (len == 5 && ascii_eq_ignore_case(text->data + i, "false", 5)) {
        *out = 0;
        return 1;
    }
    return 0;
}

int32_t csxx_parse_bool(void *value) {
    int res = 0;
    int status = parse_bool_bytes(value, &res);
    if (status < 0) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null string reference");
        return 0;
    }
    if (!status) {
        runtime_fault(FAULT_FORMAT, "invalid boolean");
        return 0;
    }
    return res;
}

int32_t csxx_try_parse_bool(void *value, void *out_storage) {
    int res = 0;
    int ok = parse_bool_bytes(value, &res) == 1;
    uint8_t byte = (uint8_t)(ok ? res : 0);
    memcpy(out_storage, &byte, 1);
    return ok;
}

static int decode_single_utf16(const Text *text, uint16_t *out) {
    if (!text || text->units != 1) return 0;
    if (text->bytes == 1) {
        *out = (unsigned char)text->data[0];
        return 1;
    }
    const unsigned char *p = (const unsigned char *)text->data;
    if (text->bytes == 2) {
        *out = (uint16_t)(((p[0] & 0x1Fu) << 6) | (p[1] & 0x3Fu));
        return 1;
    }
    if (text->bytes == 3) {
        *out = (uint16_t)(((p[0] & 0x0Fu) << 12) | ((p[1] & 0x3Fu) << 6) | (p[2] & 0x3Fu));
        return 1;
    }
    return 0;
}

int32_t csxx_parse_char(void *value) {
    Text *text = value;
    if (!text) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null string reference");
        return 0;
    }
    uint16_t unit = 0;
    if (!decode_single_utf16(text, &unit)) {
        runtime_fault(FAULT_FORMAT, "String must be exactly one character long.");
        return 0;
    }
    return unit;
}

int32_t csxx_try_parse_char(void *value, void *out_storage) {
    uint16_t unit = 0;
    int ok = decode_single_utf16(value, &unit);
    if (!ok) unit = 0;
    memcpy(out_storage, &unit, sizeof unit);
    return ok;
}

void *csxx_from_char(int32_t code) {
    uint32_t u = (uint16_t)code;
    char buf[4];
    int n;
    if (u < 0x80) {
        buf[0] = (char)u;
        n = 1;
    } else if (u < 0x800) {
        buf[0] = (char)(0xC0 | (u >> 6));
        buf[1] = (char)(0x80 | (u & 0x3F));
        n = 2;
    } else if (u >= 0xD800 && u <= 0xDFFF) {
        // Replace unpaired UTF-16 surrogate with U+FFFD in UTF-8 string storage.
        buf[0] = (char)0xEF;
        buf[1] = (char)0xBF;
        buf[2] = (char)0xBD;
        n = 3;
    } else {
        buf[0] = (char)(0xE0 | (u >> 12));
        buf[1] = (char)(0x80 | ((u >> 6) & 0x3F));
        buf[2] = (char)(0x80 | (u & 0x3F));
        n = 3;
    }
    return copy_text(buf, n, 1);
}

int32_t csxx_string_char(void *value, int32_t index) {
    const Text *text = value;
    if (!text) {
        runtime_fault(FAULT_NULL, "null string reference");
        return 0;
    }
    if ((uint32_t)index >= (uint32_t)text->units) {
        runtime_fault(FAULT_INDEX, "string index out of bounds");
        return 0;
    }
    if (text->bytes == text->units) {
        return (unsigned char)text->data[index];
    }
    int32_t unit_pos = 0;
    for (int32_t i = 0; i < text->bytes;) {
        const unsigned char *p = (const unsigned char *)text->data + i;
        int w = scalar_width(*p);
        if (w == 1) {
            if (unit_pos == index) return p[0];
            unit_pos += 1;
        } else if (w == 2) {
            if (unit_pos == index) return ((p[0] & 0x1F) << 6) | (p[1] & 0x3F);
            unit_pos += 1;
        } else if (w == 3) {
            if (unit_pos == index)
                return ((p[0] & 0x0F) << 12) | ((p[1] & 0x3F) << 6) | (p[2] & 0x3F);
            unit_pos += 1;
        } else {
            uint32_t cp = ((uint32_t)(p[0] & 0x07) << 18) |
                          ((uint32_t)(p[1] & 0x3F) << 12) |
                          ((uint32_t)(p[2] & 0x3F) << 6) |
                          (uint32_t)(p[3] & 0x3F);
            cp -= 0x10000;
            if (unit_pos == index) return 0xD800 + (int32_t)(cp >> 10);
            if (unit_pos + 1 == index) return 0xDC00 + (int32_t)(cp & 0x3FF);
            unit_pos += 2;
        }
        i += w;
    }
    return 0;
}

void *csxx_string_chars(void *value) {
    const Text *text = value;
    if (!text) {
        runtime_fault(FAULT_NULL, "null string reference");
        return NULL;
    }
    Array *arr = csxx_array(text->units, sizeof(uint16_t), NULL);
    uint16_t *dst = (uint16_t *)arr->data;
    if (text->bytes == text->units) {
        for (int32_t i = 0; i < text->units; ++i) dst[i] = (unsigned char)text->data[i];
        return arr;
    }
    int32_t k = 0;
    for (int32_t i = 0; i < text->bytes;) {
        const unsigned char *p = (const unsigned char *)text->data + i;
        int w = scalar_width(*p);
        if (w == 1) dst[k++] = p[0];
        else if (w == 2) dst[k++] = (uint16_t)(((p[0] & 0x1F) << 6) | (p[1] & 0x3F));
        else if (w == 3)
            dst[k++] = (uint16_t)(((p[0] & 0x0F) << 12) | ((p[1] & 0x3F) << 6) | (p[2] & 0x3F));
        else {
            uint32_t cp = ((uint32_t)(p[0] & 0x07) << 18) |
                          ((uint32_t)(p[1] & 0x3F) << 12) |
                          ((uint32_t)(p[2] & 0x3F) << 6) |
                          (uint32_t)(p[3] & 0x3F);
            cp -= 0x10000;
            dst[k++] = (uint16_t)(0xD800 + (cp >> 10));
            dst[k++] = (uint16_t)(0xDC00 + (cp & 0x3FF));
        }
        i += w;
    }
    return arr;
}

void *csxx_chars_string(void *chars_array) {
    Array *arr = chars_array;
    if (!arr) return new_text(0);
    const uint16_t *src = (const uint16_t *)arr->data;
    int32_t len = arr->length;
    int64_t utf8_bytes = 0;
    int32_t units = 0;
    for (int32_t i = 0; i < len; ++i) {
        uint32_t u = src[i];
        if (u >= 0xD800 && u <= 0xDBFF && i + 1 < len && src[i + 1] >= 0xDC00 && src[i + 1] <= 0xDFFF) {
            utf8_bytes += 4;
            units += 2;
            ++i;
        } else if (u < 0x80) {
            utf8_bytes += 1;
            units += 1;
        } else if (u < 0x800) {
            utf8_bytes += 2;
            units += 1;
        } else {
            utf8_bytes += 3;
            units += 1;
        }
    }
    Text *out = new_text(utf8_bytes);
    out->units = units;
    char *dst = out->data;
    for (int32_t i = 0; i < len; ++i) {
        uint32_t u = src[i];
        if (u >= 0xD800 && u <= 0xDBFF && i + 1 < len && src[i + 1] >= 0xDC00 && src[i + 1] <= 0xDFFF) {
            uint32_t cp = 0x10000 + (((u - 0xD800) << 10) | (src[++i] - 0xDC00));
            *dst++ = (char)(0xF0 | (cp >> 18));
            *dst++ = (char)(0x80 | ((cp >> 12) & 0x3F));
            *dst++ = (char)(0x80 | ((cp >> 6) & 0x3F));
            *dst++ = (char)(0x80 | (cp & 0x3F));
        } else if (u < 0x80) {
            *dst++ = (char)u;
        } else if (u < 0x800) {
            *dst++ = (char)(0xC0 | (u >> 6));
            *dst++ = (char)(0x80 | (u & 0x3F));
        } else {
            if (u >= 0xD800 && u <= 0xDFFF) u = 0xFFFD;
            *dst++ = (char)(0xE0 | (u >> 12));
            *dst++ = (char)(0x80 | ((u >> 6) & 0x3F));
            *dst++ = (char)(0x80 | (u & 0x3F));
        }
    }
    return out;
}

int32_t csxx_char_op(int32_t kind, int32_t ch) {
    uint32_t u = (uint16_t)ch;
    switch (kind) {
    case 0: // IsDigit
        return (u >= '0' && u <= '9');
    case 1: // IsLetter
        return (u >= 'A' && u <= 'Z') || (u >= 'a' && u <= 'z') || (u >= 0xC0 && u <= 0x02AF && u != 0xD7 && u != 0xF7);
    case 2: // IsLetterOrDigit
        return csxx_char_op(0, ch) || csxx_char_op(1, ch);
    case 3: // IsWhiteSpace
        return u == ' ' || (u >= '\t' && u <= '\r') || u == 0x85 || u == 0xA0 ||
               (u >= 0x2000 && u <= 0x200A) || u == 0x2028 || u == 0x2029 || u == 0x202F || u == 0x205F || u == 0x3000;
    case 4: // IsUpper
        return (u >= 'A' && u <= 'Z') || (u >= 0xC0 && u <= 0xDE && u != 0xD7);
    case 5: // IsLower
        return (u >= 'a' && u <= 'z') || (u >= 0xDF && u <= 0xFF && u != 0xF7);
    case 6: // ToUpper / ToUpperInvariant
        if (u >= 'a' && u <= 'z') return (int32_t)(u - 32);
        if (u >= 0xE0 && u <= 0xFE && u != 0xF7) return (int32_t)(u - 32);
        return (int32_t)u;
    case 7: // ToLower / ToLowerInvariant
        if (u >= 'A' && u <= 'Z') return (int32_t)(u + 32);
        if (u >= 0xC0 && u <= 0xDE && u != 0xD7) return (int32_t)(u + 32);
        return (int32_t)u;
    default:
        return 0;
    }
}

static uint32_t decode_utf8_scalar(const char *p, int *width, int *units) {
    unsigned char b0 = (unsigned char)p[0];
    if (b0 < 0x80) {
        *width = 1;
        *units = 1;
        return b0;
    }
    if (b0 < 0xE0) {
        *width = 2;
        *units = 1;
        return ((uint32_t)(b0 & 0x1F) << 6) | (uint32_t)((unsigned char)p[1] & 0x3F);
    }
    if (b0 < 0xF0) {
        *width = 3;
        *units = 1;
        return ((uint32_t)(b0 & 0x0F) << 12) |
               ((uint32_t)((unsigned char)p[1] & 0x3F) << 6) |
               (uint32_t)((unsigned char)p[2] & 0x3F);
    }
    *width = 4;
    *units = 2;
    return ((uint32_t)(b0 & 0x07) << 18) |
           ((uint32_t)((unsigned char)p[1] & 0x3F) << 12) |
           ((uint32_t)((unsigned char)p[2] & 0x3F) << 6) |
           (uint32_t)((unsigned char)p[3] & 0x3F);
}

static int encode_utf16_unit_utf8(uint32_t u, char out[4]) {
    if (u < 0x80) {
        out[0] = (char)u;
        return 1;
    }
    if (u < 0x800) {
        out[0] = (char)(0xC0 | (u >> 6));
        out[1] = (char)(0x80 | (u & 0x3F));
        return 2;
    }
    if (u >= 0xD800 && u <= 0xDFFF) u = 0xFFFD;
    out[0] = (char)(0xE0 | (u >> 12));
    out[1] = (char)(0x80 | ((u >> 6) & 0x3F));
    out[2] = (char)(0x80 | (u & 0x3F));
    return 3;
}

static uint32_t fold_scalar_upper(uint32_t cp) {
    return cp <= 0xFFFF ? (uint32_t)(uint16_t)csxx_char_op(6, (int32_t)cp) : cp;
}

int32_t csxx_is_null_or_ws(void *value) {
    if (!value) return 1;
    const Text *t = value;
    for (int32_t i = 0; i < t->bytes;) {
        if (!whitespace(t->data + i)) return 0;
        i += scalar_width((unsigned char)t->data[i]);
    }
    return 1;
}

void *csxx_string_case(void *value, int32_t upper) {
    Text *t = value;
    if (!t) FAIL("null string reference");
    if (!t->bytes) return t;
    int64_t out_bytes = 0;
    int32_t out_units = 0;
    int changed = 0;
    for (int32_t i = 0; i < t->bytes;) {
        int w = 0, u = 0;
        uint32_t cp = decode_utf8_scalar(t->data + i, &w, &u);
        if (u == 1) {
            uint32_t mapped = (uint32_t)(uint16_t)csxx_char_op(upper ? 6 : 7, (int32_t)cp);
            if (mapped != cp) changed = 1;
            char tmp[4];
            out_bytes += encode_utf16_unit_utf8(mapped, tmp);
            out_units += 1;
        } else {
            out_bytes += w;
            out_units += u;
        }
        i += w;
    }
    if (!changed) return t;
    Text *out = new_text(out_bytes);
    out->units = out_units;
    char *dst = out->data;
    for (int32_t i = 0; i < t->bytes;) {
        int w = 0, u = 0;
        uint32_t cp = decode_utf8_scalar(t->data + i, &w, &u);
        if (u == 1) {
            uint32_t mapped = (uint32_t)(uint16_t)csxx_char_op(upper ? 6 : 7, (int32_t)cp);
            dst += encode_utf16_unit_utf8(mapped, dst);
        } else {
            memcpy(dst, t->data + i, (size_t)w);
            dst += w;
        }
        i += w;
    }
    return out;
}

static int match_trim_char(const char *p, int32_t has_char, uint32_t target) {
    if (!has_char) return whitespace(p);
    int w = 0, u = 0;
    uint32_t cp = decode_utf8_scalar(p, &w, &u);
    return u == 1 && cp == target;
}

void *csxx_trim_ex(void *value, int32_t mode, int32_t has_char, int32_t trim_ch) {
    Text *text = value;
    int32_t units = csxx_strlen(text);
    uint32_t target = (uint16_t)trim_ch;
    if (has_char && target >= 0xD800 && target <= 0xDFFF) target = 0xFFFD;
    int32_t start = 0, end = text->bytes;
    if (mode == 0 || mode == 1) {
        while (start < end && match_trim_char(text->data + start, has_char, target)) {
            start += scalar_width((unsigned char)text->data[start]);
            --units;
        }
    }
    if (mode == 0 || mode == 2) {
        while (end > start) {
            int32_t i = end - 1;
            while (i > start && (text->data[i] & 0xc0) == 0x80) --i;
            if (!match_trim_char(text->data + i, has_char, target)) break;
            end = i;
            --units;
        }
    }
    return slice(text, start, end, units);
}

static int match_trim_set(const char *p, const uint16_t *chars, int32_t count) {
    int w = 0, u = 0;
    uint32_t cp = decode_utf8_scalar(p, &w, &u);
    if (u != 1) return 0;
    for (int32_t k = 0; k < count; ++k) {
        uint32_t target = chars[k];
        if (target >= 0xD800 && target <= 0xDFFF) target = 0xFFFD;
        if (cp == target) return 1;
    }
    return 0;
}

void *csxx_trim_chars(void *value, int32_t mode, void *chars_obj) {
    if (!chars_obj) return csxx_trim_ex(value, mode, 0, 0);
    Array *arr = (Array *)chars_obj;
    Text *text = (Text *)value;
    int32_t units = csxx_strlen(text);
    if (arr->length == 0) return slice(text, 0, text->bytes, units);
    const uint16_t *chars = (const uint16_t *)arr->data;
    int32_t start = 0, end = text->bytes;
    if (mode == 0 || mode == 1) {
        while (start < end && match_trim_set(text->data + start, chars, arr->length)) {
            start += scalar_width((unsigned char)text->data[start]);
            --units;
        }
    }
    if (mode == 0 || mode == 2) {
        while (end > start) {
            int32_t i = end - 1;
            while (i > start && (text->data[i] & 0xc0) == 0x80) --i;
            if (!match_trim_set(text->data + i, chars, arr->length)) break;
            end = i;
            --units;
        }
    }
    return slice(text, start, end, units);
}

void *csxx_string_pad(void *value, int32_t total_width, int32_t pad_ch, int32_t right) {
    Text *text = value;
    int32_t len = csxx_strlen(text);
    if (total_width < 0) {
        runtime_fault(FAULT_RANGE, "totalWidth cannot be negative");
        return NULL;
    }
    if (total_width <= len) return text;
    int32_t pad_count = total_width - len;
    char enc[4];
    int enc_len = encode_utf16_unit_utf8((uint16_t)pad_ch, enc);
    int64_t total_bytes = (int64_t)text->bytes + (int64_t)pad_count * enc_len;
    Text *out = new_text(total_bytes);
    out->units = total_width;
    char *dst = out->data;
    if (right) {
        if (text->bytes) {
            memcpy(dst, text->data, (size_t)text->bytes);
            dst += text->bytes;
        }
        if (enc_len == 1) {
            memset(dst, (unsigned char)enc[0], (size_t)pad_count);
        } else {
            for (int32_t i = 0; i < pad_count; ++i, dst += enc_len) {
                memcpy(dst, enc, (size_t)enc_len);
            }
        }
    } else {
        if (enc_len == 1) {
            memset(dst, (unsigned char)enc[0], (size_t)pad_count);
            dst += pad_count;
        } else {
            for (int32_t i = 0; i < pad_count; ++i, dst += enc_len) {
                memcpy(dst, enc, (size_t)enc_len);
            }
        }
        if (text->bytes) memcpy(dst, text->data, (size_t)text->bytes);
    }
    return out;
}

void *csxx_string_repeat_char(int32_t ch, int32_t count) {
    if (count < 0) {
        runtime_fault(FAULT_RANGE, "string count cannot be negative");
        return NULL;
    }
    if (count == 0) return new_text(0);
    char enc[4];
    int enc_len = encode_utf16_unit_utf8((uint16_t)ch, enc);
    int64_t total_bytes = (int64_t)count * enc_len;
    Text *out = new_text(total_bytes);
    out->units = count;
    if (enc_len == 1) {
        memset(out->data, (unsigned char)enc[0], (size_t)count);
    } else {
        char *dst = out->data;
        for (int32_t i = 0; i < count; ++i, dst += enc_len) {
            memcpy(dst, enc, (size_t)enc_len);
        }
    }
    return out;
}

void *csxx_chars_slice_string(void *chars_array, int32_t start, int32_t len, int32_t has_slice) {
    Array *arr = chars_array;
    if (!arr) {
        if (!has_slice) return new_text(0);
        runtime_fault(FAULT_NULL_ARGUMENT, "null char array");
        return NULL;
    }
    if (!has_slice) {
        start = 0;
        len = arr->length;
    } else if (start < 0 || len < 0 || start > arr->length - len) {
        runtime_fault(FAULT_RANGE, "char array range out of bounds");
        return NULL;
    }
    if (len == 0) return new_text(0);
    arr = array_storage(arr);
    const uint16_t *src = (const uint16_t *)arr->data + start;
    int64_t utf8_bytes = 0;
    int32_t units = 0;
    for (int32_t i = 0; i < len; ++i) {
        uint32_t u = src[i];
        if (u >= 0xD800 && u <= 0xDBFF && i + 1 < len && src[i + 1] >= 0xDC00 && src[i + 1] <= 0xDFFF) {
            utf8_bytes += 4;
            units += 2;
            ++i;
        } else if (u < 0x80) {
            utf8_bytes += 1;
            units += 1;
        } else if (u < 0x800) {
            utf8_bytes += 2;
            units += 1;
        } else {
            utf8_bytes += 3;
            units += 1;
        }
    }
    Text *out = new_text(utf8_bytes);
    out->units = units;
    char *dst = out->data;
    for (int32_t i = 0; i < len; ++i) {
        uint32_t u = src[i];
        if (u >= 0xD800 && u <= 0xDBFF && i + 1 < len && src[i + 1] >= 0xDC00 && src[i + 1] <= 0xDFFF) {
            uint32_t cp = 0x10000 + (((u - 0xD800) << 10) | (src[++i] - 0xDC00));
            *dst++ = (char)(0xF0 | (cp >> 18));
            *dst++ = (char)(0x80 | ((cp >> 12) & 0x3F));
            *dst++ = (char)(0x80 | ((cp >> 6) & 0x3F));
            *dst++ = (char)(0x80 | (cp & 0x3F));
        } else {
            dst += encode_utf16_unit_utf8(u, dst);
        }
    }
    return out;
}

static int match_at_utf8(const Text *text, int32_t byte_pos, const Text *needle, int ignore_case) {
    if (!ignore_case) {
        if (byte_pos + needle->bytes > text->bytes) return 0;
        return needle->bytes == 0 || memcmp(text->data + byte_pos, needle->data, (size_t)needle->bytes) == 0;
    }
    int32_t ti = byte_pos, ni = 0;
    while (ni < needle->bytes) {
        if (ti >= text->bytes) return 0;
        int tw = 0, tu = 0, nw = 0, nu = 0;
        uint32_t tc = fold_scalar_upper(decode_utf8_scalar(text->data + ti, &tw, &tu));
        uint32_t nc = fold_scalar_upper(decode_utf8_scalar(needle->data + ni, &nw, &nu));
        if (tc != nc) return 0;
        ti += tw;
        ni += nw;
    }
    return 1;
}

int32_t csxx_string_search_ex(void *value, void *pattern, int32_t start_units, int32_t has_start, int32_t comparison, int32_t op) {
    if (comparison < 0 || comparison > 5) {
        runtime_fault(FAULT_ARGUMENT, "invalid StringComparison value");
        return 0;
    }
    int ignore_case = (comparison == 1 || comparison == 3 || comparison == 5);
    const Text *text = value;
    const Text *needle = pattern;
    if (op == 5) {
        if (text == needle) return 1;
        if (!text || !needle) return 0;
        if (text->units != needle->units) return 0;
        if (!ignore_case) return text->bytes == needle->bytes && memcmp(text->data, needle->data, (size_t)text->bytes) == 0;
        return match_at_utf8(text, 0, needle, 1);
    }
    if (op == 6) {
        if (text == needle) return 0;
        if (!text || !needle) return text ? 1 : -1;
        if (!ignore_case) return csxx_compare_ordinal(value, pattern);
        int32_t ti = 0, ni = 0;
        while (ti < text->bytes && ni < needle->bytes) {
            int tw = 0, tu = 0, nw = 0, nu = 0;
            uint32_t tc = fold_scalar_upper(decode_utf8_scalar(text->data + ti, &tw, &tu));
            uint32_t nc = fold_scalar_upper(decode_utf8_scalar(needle->data + ni, &nw, &nu));
            if (tc != nc) {
                if (tc >= 0x10000 && nc >= 0xE000 && nc <= 0xFFFF) return -1;
                if (nc >= 0x10000 && tc >= 0xE000 && tc <= 0xFFFF) return 1;
                return tc < nc ? -1 : 1;
            }
            ti += tw;
            ni += nw;
        }
        return (ti < text->bytes) - (ni < needle->bytes);
    }
    if (!text) FAIL("null string reference");
    if (!needle) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null string argument");
        return -1;
    }
    if (op == 2) {
        if (needle->units > text->units) return 0;
        return match_at_utf8(text, 0, needle, ignore_case);
    }
    if (op == 3) {
        if (needle->units > text->units) return 0;
        if (!needle->bytes) return 1;
        if (!ignore_case) {
            if (needle->bytes > text->bytes) return 0;
            return memcmp(text->data + (text->bytes - needle->bytes), needle->data, (size_t)needle->bytes) == 0;
        }
        int32_t skip_units = text->units - needle->units;
        int32_t byte_pos = advance_units(text, 0, skip_units);
        if (byte_pos < 0) return 0;
        return match_at_utf8(text, byte_pos, needle, 1);
    }
    if (op == 4) {
        if (!needle->bytes) return 1;
        if (!ignore_case) return csxx_contains(value, pattern);
        for (int32_t bi = 0; bi < text->bytes;) {
            if (match_at_utf8(text, bi, needle, 1)) return 1;
            bi += scalar_width((unsigned char)text->data[bi]);
        }
        return 0;
    }
    if (op == 0) {
        int32_t start = has_start ? start_units : 0;
        if (start < 0 || start > text->units) {
            runtime_fault(FAULT_RANGE, "startIndex out of range");
            return -1;
        }
        if (!needle->bytes) return start;
        int32_t byte_pos = advance_units(text, 0, start);
        if (byte_pos < 0) return -1;
        int32_t cur_unit = start;
        while (byte_pos < text->bytes && cur_unit + needle->units <= text->units) {
            if (match_at_utf8(text, byte_pos, needle, ignore_case)) return cur_unit;
            int w = scalar_width((unsigned char)text->data[byte_pos]);
            cur_unit += (w == 4) ? 2 : 1;
            byte_pos += w;
        }
        return -1;
    }
    if (text->units == 0) {
        if (has_start && start_units != 0 && start_units != -1) {
            runtime_fault(FAULT_RANGE, "startIndex out of range");
            return -1;
        }
        return needle->bytes == 0 && (!has_start || start_units == 0) ? 0 : -1;
    }
    int32_t max_end_unit = text->units;
    if (has_start) {
        if (start_units < 0 || start_units >= text->units) {
            runtime_fault(FAULT_RANGE, "startIndex out of range");
            return -1;
        }
        max_end_unit = start_units + 1;
    }
    if (!needle->bytes) return has_start ? start_units : text->units;
    int32_t last_hit = -1;
    int32_t cur_unit = 0;
    for (int32_t bi = 0; bi < text->bytes;) {
        if (cur_unit + needle->units > max_end_unit) break;
        if (match_at_utf8(text, bi, needle, ignore_case)) last_hit = cur_unit;
        int w = scalar_width((unsigned char)text->data[bi]);
        cur_unit += (w == 4) ? 2 : 1;
        bi += w;
    }
    return last_hit;
}

void *csxx_string_edit(void *value, int32_t idx, int32_t arg2, void *ins_str, int32_t op) {
    Text *text = value;
    int32_t len = csxx_strlen(text);
    if (op == 0) {
        Text *ins = ins_str;
        if (!ins) {
            runtime_fault(FAULT_NULL_ARGUMENT, "null insert string");
            return NULL;
        }
        if (idx < 0 || idx > len) {
            runtime_fault(FAULT_RANGE, "insert startIndex out of range");
            return NULL;
        }
        if (!ins->bytes) return text;
        int32_t bpos = advance_units(text, 0, idx);
        if (bpos < 0) return NULL;
        Text *out = new_text((int64_t)text->bytes + ins->bytes);
        out->units = text->units + ins->units;
        if (bpos) memcpy(out->data, text->data, (size_t)bpos);
        memcpy(out->data + bpos, ins->data, (size_t)ins->bytes);
        if (bpos < text->bytes) memcpy(out->data + bpos + ins->bytes, text->data + bpos, (size_t)(text->bytes - bpos));
        return out;
    }
    if (op == 1) {
        int has_count = (arg2 >= 0);
        int32_t count = has_count ? arg2 : (len - idx);
        if (!has_count && arg2 < -1) {
            runtime_fault(FAULT_RANGE, "remove count cannot be negative");
            return NULL;
        }
        if (idx < 0 || idx > len || count < 0 || count > len - idx) {
            runtime_fault(FAULT_RANGE, "remove range out of bounds");
            return NULL;
        }
        if (count == 0) return text;
        int32_t bstart = advance_units(text, 0, idx);
        if (bstart < 0) return NULL;
        int32_t bend = count == len - idx ? text->bytes : advance_units(text, bstart, count);
        if (bend < 0) return NULL;
        int32_t rem_bytes = text->bytes - (bend - bstart);
        Text *out = new_text(rem_bytes);
        out->units = len - count;
        if (bstart) memcpy(out->data, text->data, (size_t)bstart);
        if (bend < text->bytes) memcpy(out->data + bstart, text->data + bend, (size_t)(text->bytes - bend));
        return out;
    }
    uint32_t old_u = (uint16_t)idx;
    uint32_t new_u = (uint16_t)arg2;
    if (old_u == new_u) return text;
    if (old_u >= 0xD800 && old_u <= 0xDFFF) old_u = 0xFFFD;
    char new_enc[4];
    int new_enc_len = encode_utf16_unit_utf8(new_u, new_enc);
    int32_t hits = 0;
    int old_enc_len = 0;
    for (int32_t i = 0; i < text->bytes;) {
        int w = 0, u = 0;
        uint32_t cp = decode_utf8_scalar(text->data + i, &w, &u);
        if (u == 1 && cp == old_u) {
            ++hits;
            old_enc_len = w;
        }
        i += w;
    }
    if (!hits) return text;
    int64_t out_bytes = (int64_t)text->bytes + (int64_t)hits * (new_enc_len - old_enc_len);
    Text *out = new_text(out_bytes);
    out->units = text->units;
    char *dst = out->data;
    for (int32_t i = 0; i < text->bytes;) {
        int w = 0, u = 0;
        uint32_t cp = decode_utf8_scalar(text->data + i, &w, &u);
        if (u == 1 && cp == old_u) {
            memcpy(dst, new_enc, (size_t)new_enc_len);
            dst += new_enc_len;
        } else {
            memcpy(dst, text->data + i, (size_t)w);
            dst += w;
        }
        i += w;
    }
    return out;
}

static int match_split_delim(const Text *text, int32_t pos, Array *seps, int32_t sep_is_chars, int32_t *delim_bytes) {
    if (!seps || seps->length == 0) {
        if (whitespace(text->data + pos)) {
            *delim_bytes = scalar_width((unsigned char)text->data[pos]);
            return 1;
        }
        return 0;
    }
    if (sep_is_chars) {
        int w = 0, u = 0;
        uint32_t cp = decode_utf8_scalar(text->data + pos, &w, &u);
        if (u != 1) return 0;
        const uint16_t *chars = (const uint16_t *)seps->data;
        for (int32_t i = 0; i < seps->length; ++i) {
            uint32_t target = chars[i];
            if (target >= 0xD800 && target <= 0xDFFF) target = 0xFFFD;
            if (cp == target) {
                *delim_bytes = w;
                return 1;
            }
        }
        return 0;
    }
    Text **strs = (Text **)seps->data;
    for (int32_t i = 0; i < seps->length; ++i) {
        Text *s = strs[i];
        if (s && s->bytes > 0 && pos + s->bytes <= text->bytes &&
            memcmp(text->data + pos, s->data, (size_t)s->bytes) == 0) {
            *delim_bytes = s->bytes;
            return 1;
        }
    }
    return 0;
}

static void trim_utf8_span(const char *data, int32_t *start, int32_t *end) {
    while (*start < *end && whitespace(data + *start)) {
        *start += scalar_width((unsigned char)data[*start]);
    }
    while (*end > *start) {
        int32_t i = *end - 1;
        while (i > *start && (data[i] & 0xc0) == 0x80) --i;
        if (!whitespace(data + i)) break;
        *end = i;
    }
}

void *csxx_split_ex(void *value, void *seps_obj, int32_t sep_is_chars, int32_t options) {
    Text *text = value;
    if (!text) FAIL("null string reference");
    if (options < 0 || options > 3) {
        runtime_fault(FAULT_ARGUMENT, "invalid StringSplitOptions");
        return NULL;
    }
    Array *seps = seps_obj ? array_storage((Array *)seps_obj) : NULL;
    int remove_empty = (options & 1) != 0;
    int trim_entries = (options & 2) != 0;
    int32_t cap = 16, count = 0;
    int32_t *starts = malloc((size_t)cap * 2 * sizeof(int32_t));
    if (!starts) FAIL("out of memory");
    int32_t seg_start = 0, pos = 0;
    while (pos <= text->bytes) {
        int32_t dbytes = 0;
        int is_end = (pos == text->bytes);
        if (is_end || match_split_delim(text, pos, seps, sep_is_chars, &dbytes)) {
            int32_t s = seg_start, e = pos;
            if (trim_entries) trim_utf8_span(text->data, &s, &e);
            if (!remove_empty || e > s) {
                if (count == cap) {
                    if (cap > INT32_MAX / 4) { free(starts); FAIL("too many split fields"); }
                    cap *= 2;
                    int32_t *grown = realloc(starts, (size_t)cap * 2 * sizeof(int32_t));
                    if (!grown) { free(starts); FAIL("out of memory"); }
                    starts = grown;
                }
                starts[count * 2] = s;
                starts[count * 2 + 1] = e;
                ++count;
            }
            if (is_end) break;
            pos += dbytes;
            seg_start = pos;
        } else {
            pos += scalar_width((unsigned char)text->data[pos]);
        }
    }
    Array *array = text_array(count);
    Text **parts = (Text **)array->data;
    Text *empty = NULL;
    for (int32_t i = 0; i < count; ++i) {
        int32_t s = starts[i * 2], e = starts[i * 2 + 1];
        if (s == e) {
            if (!empty) empty = new_text(0);
            parts[i] = empty;
        } else if (s == 0 && e == text->bytes) {
            parts[i] = text;
        } else if (text->bytes == text->units) {
            parts[i] = copy_text(text->data + s, e - s, e - s);
        } else {
            parts[i] = csxx_string(text->data + s, e - s);
        }
    }
    free(starts);
    return array;
}

// --- Portable 128-bit System.Decimal (96-bit mantissa + base-10 scale 0..28 + sign) ---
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
    d.scale = (int)((flags >> 16) & 0xFF);
    if (d.scale > 28) d.scale = 28;
    d.neg = (int)((flags >> 31) & 1);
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

static int mp6_is_zero(const uint32_t m[6]) {
    return (m[0] | m[1] | m[2] | m[3] | m[4] | m[5]) == 0;
}

static int mp6_fits96(const uint32_t m[6]) {
    return (m[3] | m[4] | m[5]) == 0;
}

static int mp6_cmp(const uint32_t a[6], const uint32_t b[6]) {
    for (int i = 5; i >= 0; --i) {
        if (a[i] != b[i]) return a[i] < b[i] ? -1 : 1;
    }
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
        uint64_t ai = a[i];
        uint64_t bi = (uint64_t)b[i] + borrow;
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

double csxx_round_f64(double x, int32_t digits, int32_t mode) {
    if (digits < 0 || digits > 15) {
        runtime_fault(FAULT_RANGE, "rounding digits must be between 0 and 15");
        return 0.0;
    }
    if (mode < 0 || mode > 4) {
        runtime_fault(FAULT_ARGUMENT, "invalid MidpointRounding value");
        return 0.0;
    }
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
    case 0: { // ToEven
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
    case 1: { // AwayFromZero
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
    if (digits < 0 || digits > 28) {
        runtime_fault(FAULT_RANGE, "decimal rounding digits must be between 0 and 28");
        return;
    }
    if (mode < 0 || mode > 4) {
        runtime_fault(FAULT_ARGUMENT, "invalid MidpointRounding value");
        return;
    }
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

int32_t csxx_decimal_cmp(uint64_t alo, uint64_t ahi, uint64_t blo, uint64_t bhi) {
    Dec96 a = dec_unpack(alo, ahi);
    Dec96 b = dec_unpack(blo, bhi);
    int az = (a.w[0] | a.w[1] | a.w[2]) == 0;
    int bz = (b.w[0] | b.w[1] | b.w[2]) == 0;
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
    Dec96 a = dec_unpack(alo, ahi);
    Dec96 b = dec_unpack(blo, bhi);
    if (op == 1) b.neg ^= 1;
    if (op == 0 || op == 1) {
        uint32_t ma[6] = {a.w[0], a.w[1], a.w[2], 0, 0, 0};
        uint32_t mb[6] = {b.w[0], b.w[1], b.w[2], 0, 0, 0};
        int scale = a.scale > b.scale ? a.scale : b.scale;
        for (int s = a.scale; s < scale; ++s) mp6_mul10_add(ma, 0);
        for (int s = b.scale; s < scale; ++s) mp6_mul10_add(mb, 0);
        uint32_t res[6];
        int neg;
        if (a.neg == b.neg) {
            mp6_add(res, ma, mb);
            neg = a.neg;
        } else {
            int c = mp6_cmp(ma, mb);
            if (c >= 0) {
                mp6_sub(res, ma, mb);
                neg = c == 0 ? 0 : a.neg;
            } else {
                mp6_sub(res, mb, ma);
                neg = b.neg;
            }
        }
        if (!mp6_round_to_96(res, &scale, 0, 0)) {
            runtime_fault(FAULT_OVERFLOW, "decimal overflow");
            return;
        }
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
        int neg = a.neg ^ b.neg;
        if (!mp6_round_to_96(prod, &scale, 0, 0)) {
            runtime_fault(FAULT_OVERFLOW, "decimal overflow");
            return;
        }
        Dec96 d = {{prod[0], prod[1], prod[2]}, scale, neg};
        dec_pack(d, out);
        return;
    }
    if ((b.w[0] | b.w[1] | b.w[2]) == 0) {
        FAIL("division by zero");
    }
    if (op == 4) {
        uint32_t ma[6] = {a.w[0], a.w[1], a.w[2], 0, 0, 0};
        uint32_t mb[6] = {b.w[0], b.w[1], b.w[2], 0, 0, 0};
        int scale = a.scale > b.scale ? a.scale : b.scale;
        for (int s = a.scale; s < scale; ++s) mp6_mul10_add(ma, 0);
        for (int s = b.scale; s < scale; ++s) mp6_mul10_add(mb, 0);
        uint32_t q[6], r[6];
        mp6_divmod(ma, mb, q, r);
        if (!mp6_round_to_96(r, &scale, 0, 0)) {
            runtime_fault(FAULT_OVERFLOW, "decimal overflow");
            return;
        }
        Dec96 d = {{r[0], r[1], r[2]}, scale, a.neg};
        dec_pack(d, out);
        return;
    }
    // op == 3: exact base-10 division with banker's rounding.
    uint32_t num[6] = {a.w[0], a.w[1], a.w[2], 0, 0, 0};
    uint32_t den[6] = {b.w[0], b.w[1], b.w[2], 0, 0, 0};
    uint32_t q[6], rem[6];
    mp6_divmod(num, den, q, rem);
    int scale = a.scale - b.scale;
    int min_scale = scale > 0 ? scale : 0;
    while ((!mp6_is_zero(rem) || scale < min_scale) && scale < 28) {
        if (q[3] != 0 || q[2] >= 0x19999999u) {
            if (scale >= 0 && mp6_fits96(q)) break;
        }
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
        if (mp6_mul10_add(q, 0) != 0 || !mp6_fits96(q)) {
            runtime_fault(FAULT_OVERFLOW, "decimal division overflow");
            return;
        }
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
    if (!mp6_round_to_96(q, &scale, extra_rem, extra_sticky)) {
        runtime_fault(FAULT_OVERFLOW, "decimal division overflow");
        return;
    }
    Dec96 d = {{q[0], q[1], q[2]}, scale, a.neg ^ b.neg};
    dec_pack(d, out);
}

void csxx_decimal_from_i64(int64_t v, int32_t is_unsigned, void *out) {
    Dec96 d = {{0, 0, 0}, 0, 0};
    uint64_t mag;
    if (is_unsigned) {
        mag = (uint64_t)v;
    } else if (v < 0) {
        d.neg = 1;
        mag = 0u - (uint64_t)v;
    } else {
        mag = (uint64_t)v;
    }
    d.w[0] = (uint32_t)mag;
    d.w[1] = (uint32_t)(mag >> 32);
    dec_pack(d, out);
}

int64_t csxx_decimal_to_i64(uint64_t lo, uint64_t hi, int32_t code, int32_t checked) {
    (void)checked;
    Dec96 d = dec_unpack(lo, hi);
    uint32_t m[6] = {d.w[0], d.w[1], d.w[2], 0, 0, 0};
    while (d.scale > 0) {
        mp6_div10(m);
        --d.scale;
    }
    if ((m[0] | m[1] | m[2]) == 0) return 0;
    if (m[2] != 0) goto overflow;
    uint64_t mag = (uint64_t)m[0] | ((uint64_t)m[1] << 32);
    if (code == 8 || code < 0) {
        if (d.neg) goto overflow;
        uint64_t max_u = code == 8 ? UINT8_MAX : code == -16 ? UINT16_MAX : code == -32 ? UINT32_MAX : UINT64_MAX;
        if (mag > max_u) goto overflow;
        return (int64_t)mag;
    } else {
        uint64_t max_pos = code == 108 ? INT8_MAX : code == 16 ? INT16_MAX : code == 32 ? INT32_MAX : INT64_MAX;
        uint64_t limit = max_pos + (uint64_t)d.neg;
        if (mag > limit) goto overflow;
        uint64_t raw = d.neg ? (0u - mag) : mag;
        int64_t res;
        memcpy(&res, &raw, sizeof res);
        return res;
    }
overflow:
    runtime_fault(FAULT_OVERFLOW, "decimal to integer overflow");
    return 0;
}

double csxx_decimal_to_f64(uint64_t lo, uint64_t hi) {
    Dec96 d = dec_unpack(lo, hi);
    double v = (double)d.w[2] * 18446744073709551616.0 +
               (double)d.w[1] * 4294967296.0 +
               (double)d.w[0];
    static const double p10[29] = {
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9,
        1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19,
        1e20, 1e21, 1e22, 1e23, 1e24, 1e25, 1e26, 1e27, 1e28
    };
    if (d.scale > 0) v /= p10[d.scale];
    return d.neg ? -v : v;
}

static int parse_decimal128_bytes(const char *s, int32_t len, void *out, int *err_kind) {
    memset(out, 0, 16);
    if (!s) { *err_kind = FAULT_NULL_ARGUMENT; return 0; }
    int32_t i = 0, end = len;
    while (i < end && number_space((unsigned char)s[i])) ++i;
    while (end > i && number_space((unsigned char)s[end - 1])) --end;
    if (i >= end) { *err_kind = FAULT_FORMAT; return 0; }
    int neg = 0;
    if (s[i] == '-' || s[i] == '+') {
        neg = s[i] == '-';
        ++i;
    }
    uint32_t m[6] = {0, 0, 0, 0, 0, 0};
    int seen_digit = 0, seen_dot = 0;
    int scale = 0;
    int extra_digits = 0;
    uint32_t round_digit = 0;
    int sticky = 0;
    while (i < end && s[i] != 'e' && s[i] != 'E') {
        char c = s[i];
        if (c == '.') {
            if (seen_dot) { *err_kind = FAULT_FORMAT; return 0; }
            seen_dot = 1;
            ++i;
            continue;
        }
        if (c < '0' || c > '9') { *err_kind = FAULT_FORMAT; return 0; }
        seen_digit = 1;
        uint32_t d = (uint32_t)(c - '0');
        if (!extra_digits) {
            uint32_t try_m[6];
            memcpy(try_m, m, sizeof try_m);
            if (mp6_mul10_add(try_m, d) == 0 && mp6_fits96(try_m)) {
                memcpy(m, try_m, sizeof m);
                if (seen_dot) ++scale;
            } else {
                extra_digits = 1;
                round_digit = d;
                if (!seen_dot) --scale;
            }
        } else {
            if (d != 0) sticky = 1;
            if (!seen_dot) --scale;
        }
        ++i;
    }
    if (!seen_digit) { *err_kind = FAULT_FORMAT; return 0; }
    if (i < end && (s[i] == 'e' || s[i] == 'E')) {
        ++i;
        int exp_neg = 0;
        if (i < end && (s[i] == '-' || s[i] == '+')) {
            exp_neg = s[i] == '-';
            ++i;
        }
        if (i >= end) { *err_kind = FAULT_FORMAT; return 0; }
        int exp = 0;
        while (i < end) {
            if (s[i] < '0' || s[i] > '9') { *err_kind = FAULT_FORMAT; return 0; }
            if (exp < 10000) exp = exp * 10 + (s[i] - '0');
            ++i;
        }
        scale -= exp_neg ? -exp : exp;
    }
    if (extra_digits && (round_digit > 5 || (round_digit == 5 && (sticky || (m[0] & 1u))))) {
        mp6_add_u32(m, 1);
    }
    while (scale < 0) {
        if (mp6_is_zero(m)) { scale = 0; break; }
        if (mp6_mul10_add(m, 0) != 0 || !mp6_fits96(m)) {
            *err_kind = FAULT_OVERFLOW;
            return 0;
        }
        ++scale;
    }
    if (!mp6_round_to_96(m, &scale, 0, 0)) {
        *err_kind = FAULT_OVERFLOW;
        return 0;
    }
    Dec96 d = {{m[0], m[1], m[2]}, scale, neg};
    dec_pack(d, out);
    return 1;
}

int32_t csxx_decimal_parse(void *text_ptr, int32_t throw_on_error, void *out) {
    Text *t = text_ptr;
    int err = FAULT_FORMAT;
    if (parse_decimal128_bytes(t ? t->data : NULL, t ? t->bytes : 0, out, &err)) return 1;
    if (throw_on_error) {
        runtime_fault(err, err == FAULT_OVERFLOW ? "decimal out of range" : "invalid decimal");
    }
    return 0;
}

void csxx_decimal_from_f64(double v, int32_t single, void *out) {
    memset(out, 0, 16);
    if (!isfinite(v)) {
        runtime_fault(FAULT_OVERFLOW, "cannot convert NaN or Infinity to decimal");
        return;
    }
    char buf[64];
    int n = snprintf(buf, sizeof buf, "%.*g", single ? 7 : 15, single ? (double)(float)v : v);
    int err = FAULT_OVERFLOW;
    if (n <= 0 || !parse_decimal128_bytes(buf, n, out, &err)) {
        runtime_fault(FAULT_OVERFLOW, "floating-point value overflows decimal");
    }
}

void *csxx_decimal_format(uint64_t lo, uint64_t hi, void *format) {
    Dec96 d = dec_unpack(lo, hi);
    Text *spec = format;
    char kind = spec && spec->bytes ? spec->data[0] : 'G';
    int grouped = kind == 'N' || kind == 'n';
    int fixed = kind == 'F' || kind == 'f';
    int target_scale = d.scale;
    if (kind == 'G' || kind == 'g') {
        if (spec && spec->bytes > 1) goto bad_fmt;
    } else if (grouped || fixed) {
        int prec = number_precision(spec, 2);
        if (prec < 0) goto bad_fmt;
        target_scale = prec;
    } else {
        goto bad_fmt;
    }
    uint32_t m[6] = {d.w[0], d.w[1], d.w[2], 0, 0, 0};
    int cur_scale = d.scale;
    if (cur_scale > target_scale) {
        uint32_t last_rem = 0;
        int sticky = 0;
        while (cur_scale > target_scale) {
            if (last_rem != 0) sticky = 1;
            last_rem = mp6_div10(m);
            --cur_scale;
        }
        if (last_rem > 5 || (last_rem == 5 && (sticky || (m[0] & 1u)))) {
            mp6_add_u32(m, 1);
        }
    }
    char rev[140];
    int rlen = 0;
    while (cur_scale < target_scale) {
        rev[rlen++] = '0';
        ++cur_scale;
    }
    if (mp6_is_zero(m)) {
        while (rlen <= target_scale) rev[rlen++] = '0';
    } else {
        while (!mp6_is_zero(m)) {
            rev[rlen++] = (char)('0' + mp6_div10(m));
        }
        while (rlen <= target_scale) rev[rlen++] = '0';
    }
    int is_zero = 1;
    for (int i = 0; i < rlen; ++i) {
        if (rev[i] != '0') { is_zero = 0; break; }
    }
    int whole_digits = rlen - target_scale;
    char whole[140];
    int wpos = 0;
    if (d.neg && !is_zero) whole[wpos++] = '-';
    for (int i = 0; i < whole_digits; ++i) {
        whole[wpos++] = rev[rlen - 1 - i];
    }
    char frac[140];
    for (int i = 0; i < target_scale; ++i) {
        frac[i] = rev[target_scale - 1 - i];
    }
    if (grouped) {
        return grouped_number(whole, wpos, frac, target_scale);
    }
    char out_buf[280];
    memcpy(out_buf, whole, (size_t)wpos);
    int total = wpos;
    if (target_scale > 0) {
        out_buf[total++] = '.';
        memcpy(out_buf + total, frac, (size_t)target_scale);
        total += target_scale;
    }
    return csxx_string(out_buf, total);
bad_fmt:
    runtime_fault(FAULT_FORMAT, "expected G, N or F format for decimal");
    return NULL;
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

static int32_t saved_argc;
static char **saved_argv;

void *csxx_args(int32_t argc, char **argv) {
    saved_argc = argc;
    saved_argv = argv;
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

void *csxx_exception_trace(void *value, int32_t full) {
    if (!value) {
        runtime_fault(FAULT_NULL, "null object reference");
        return NULL;
    }
    Instance *ex = value;
    char *trace = NULL;
    size_t trace_len = copy_exception_trace(ex, &trace);
    if (!full) {
        void *result = csxx_string(trace ? trace : "", (int64_t)trace_len);
        free(trace);
        return result;
    }
    const char *cls = (class_names && ex->class_tag < class_name_count && class_names[ex->class_tag])
        ? class_names[ex->class_tag] : "System.Exception";
    size_t cls_len = strlen(cls);
    Text *message = NULL;
    memcpy(&message, ex->data, sizeof message);
    size_t msg_len = message ? (size_t)message->bytes : 0;
    size_t total = cls_len + (msg_len ? 2 + msg_len : 0) + (trace_len ? 1 + trace_len : 0);
    char *buf = malloc(total ? total : 1);
    if (!buf) {
        free(trace);
        FAIL("out of memory");
    }
    size_t pos = 0;
    memcpy(buf + pos, cls, cls_len);
    pos += cls_len;
    if (msg_len) {
        buf[pos++] = ':';
        buf[pos++] = ' ';
        memcpy(buf + pos, message->data, msg_len);
        pos += msg_len;
    }
    if (trace_len) {
        buf[pos++] = '\n';
        memcpy(buf + pos, trace, trace_len);
        pos += trace_len;
    }
    free(trace);
    void *result = csxx_string(buf, (int64_t)pos);
    free(buf);
    return result;
}

_Noreturn void csxx_unhandled(void *value) {
    Instance *exception = value;
    // Every derived exception preserves System.Exception.Message at offset 0.
    Text *message;
    memcpy(&message, exception->data, sizeof message);
    char *trace = NULL;
    size_t trace_len = copy_exception_trace(exception, &trace);
    int show_trace = trace_len && (exception->layout != fault_layout || enabled("CSXX_STACK_TRACE"));
    CSXX_LOCK(stderr);
    if (exception->layout == fault_layout) fputs("CSharpX runtime error: ", stderr);
    else fputs(message ? "Unhandled exception: " : "Unhandled exception", stderr);
    fflush(stderr);
    print_text(stderr, message, 1);
    if (show_trace) {
        fwrite(trace, 1, trace_len, stderr);
        fputc('\n', stderr);
        fflush(stderr);
    }
    CSXX_UNLOCK(stderr);
    free(trace);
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
    return array_storage(array);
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

void *csxx_span_elements(Array *owner, int64_t stride) {
    if (!owner || owner->rank != 1 || owner->stride != stride)
        FAIL("expected a single-dimensional array with matching element stride");
    return array_storage(owner)->data;
}

// The caller has resolved any heap-local proxy. Check sharing here because
// a worker can acquire an array after its view was constructed.
static void move_storage(Array *from, const unsigned char *src,
                         Array *to, unsigned char *dst, int32_t count) {
    if (!count || dst == src) return;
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

// The compiler checks both spans before obtaining the addresses. A null
// owner denotes local stack storage.
void csxx_span_move(Array *source, const unsigned char *src,
                    Array *target, unsigned char *dst, int32_t count) {
    move_storage(source ? byte_storage(source) : NULL, src,
                 target ? byte_storage(target) : NULL, dst, count);
}

static int64_t primitive_bytes(Array *a, int32_t supported) {
    if (!a) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null array");
        return -1;
    }
    if (!supported || a->layout || a->stride <= 0 || a->stride > 8) {
        runtime_fault(FAULT_ARGUMENT, "array must contain primitive elements");
        return -1;
    }
    if (!can_borrow(a)) return -1;
    return (int64_t)a->length * a->stride;
}

int32_t csxx_buffer_byte_length(Array *array, int32_t supported) {
    int64_t length = primitive_bytes(array_storage(array), supported);
    if (length > INT32_MAX) {
        runtime_fault(FAULT_OVERFLOW, "array byte length exceeds Int32");
        return 0;
    }
    return length < 0 ? 0 : (int32_t)length;
}

void csxx_buffer_block_copy(Array *source, int64_t start, Array *target,
                            int64_t offset, int32_t count, int32_t supported) {
    if (!source || !target) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null array in Buffer.BlockCopy");
        return;
    }
    Array *src = array_storage(source), *dst = array_storage(target);
    int64_t available = primitive_bytes(src, supported);
    if (available < 0) return;
    int64_t capacity = primitive_bytes(dst, supported);
    if (capacity < 0) return;
    if (start < 0 || offset < 0 || count < 0) {
        runtime_fault(FAULT_RANGE, "negative byte offset or count");
        return;
    }
    if (start > available - count || offset > capacity - count) {
        runtime_fault(FAULT_ARGUMENT, "byte range exceeds array");
        return;
    }
    move_storage(src, src->data + start, dst, dst->data + offset, count);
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

// ============================================================================
// Time, Guid, Regex, Environment, and Process runtime support
// ============================================================================

#if !defined(_WIN32) && !defined(__wasm__)
#include <poll.h>
#include <pwd.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#ifdef __APPLE__
#include <crt_externs.h>
#include <mach-o/dyld.h>
#else
extern char **environ;
#endif
#endif

int64_t csxx_utc_now_ticks(void) {
#ifdef _WIN32
    FILETIME ft;
    GetSystemTimePreciseAsFileTime(&ft);
    uint64_t raw = ((uint64_t)ft.dwHighDateTime << 32) | (uint64_t)ft.dwLowDateTime;
    return (int64_t)(raw + UINT64_C(504911232000000000));
#elif defined(__wasm__)
    return INT64_C(621355968000000000);
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_REALTIME, &ts) != 0) return INT64_C(621355968000000000);
    return INT64_C(621355968000000000) + (int64_t)ts.tv_sec * INT64_C(10000000) + (int64_t)(ts.tv_nsec / 100);
#endif
}

int32_t csxx_local_offset_minutes(int64_t ticks) {
#ifdef _WIN32
    (void)ticks;
    TIME_ZONE_INFORMATION tzi;
    DWORD r = GetTimeZoneInformation(&tzi);
    LONG bias = tzi.Bias;
    if (r == TIME_ZONE_ID_DAYLIGHT) bias += tzi.DaylightBias;
    else if (r == TIME_ZONE_ID_STANDARD) bias += tzi.StandardBias;
    return (int32_t)(-bias);
#elif defined(__wasm__)
    (void)ticks;
    return 0;
#else
    int64_t sec64 = (ticks - INT64_C(621355968000000000)) / INT64_C(10000000);
    if (sec64 < INT64_C(-2208988800)) sec64 = INT64_C(-2208988800);
    if (sec64 > INT64_C(4102444800)) sec64 = INT64_C(4102444800);
    time_t sec = (time_t)sec64;
    struct tm lt;
    if (!localtime_r(&sec, &lt)) return 0;
    return (int32_t)(lt.tm_gmtoff / 60);
#endif
}

static _Thread_local uint64_t tls_rng_state[4];
static _Thread_local int tls_rng_ready;

static uint64_t rng_rotl64(uint64_t x, int k) {
    return (x << k) | (x >> (64 - k));
}

static uint64_t rng_splitmix64(uint64_t *x) {
    uint64_t z = (*x += UINT64_C(0x9E3779B97F4A7C15));
    z = (z ^ (z >> 30)) * UINT64_C(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)) * UINT64_C(0x94D049BB133111EB);
    return z ^ (z >> 31);
}

uint64_t csxx_random_u64(void) {
    if (!tls_rng_ready) {
        uint64_t seed_words[4] = {0, 0, 0, 0};
#ifdef _WIN32
        for (int i = 0; i < 8; ++i) {
            unsigned int r = 0;
            if (rand_s(&r) == 0) {
                seed_words[i >> 1] |= ((uint64_t)r) << ((i & 1) * 32);
            }
        }
#elif defined(__APPLE__)
        arc4random_buf(seed_words, sizeof seed_words);
#elif !defined(__wasm__)
        int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
        if (fd >= 0) {
            size_t got = 0;
            uint8_t *dst = (uint8_t *)seed_words;
            while (got < sizeof seed_words) {
                ssize_t n = read(fd, dst + got, sizeof seed_words - got);
                if (n <= 0) {
                    if (n < 0 && errno == EINTR) continue;
                    break;
                }
                got += (size_t)n;
            }
            close(fd);
        }
#endif
        uint64_t mix = (uint64_t)csxx_timestamp() ^ (uint64_t)(uintptr_t)&tls_rng_ready;
        for (int i = 0; i < 4; ++i) {
            tls_rng_state[i] = seed_words[i] ^ rng_splitmix64(&mix);
        }
        if ((tls_rng_state[0] | tls_rng_state[1] | tls_rng_state[2] | tls_rng_state[3]) == 0) {
            tls_rng_state[0] = UINT64_C(0x9E3779B97F4A7C15);
        }
        tls_rng_ready = 1;
    }
    uint64_t result = rng_rotl64(tls_rng_state[1] * 5u, 7) * 9u;
    uint64_t t = tls_rng_state[1] << 17;
    tls_rng_state[2] ^= tls_rng_state[0];
    tls_rng_state[3] ^= tls_rng_state[1];
    tls_rng_state[1] ^= tls_rng_state[2];
    tls_rng_state[0] ^= tls_rng_state[3];
    tls_rng_state[2] ^= t;
    tls_rng_state[3] = rng_rotl64(tls_rng_state[3], 45);
    return result;
}

void *csxx_random_guid(void) {
    uint8_t b[16];
#ifdef _WIN32
    for (int i = 0; i < 4; ++i) {
        unsigned int r = 0;
        if (rand_s(&r) != 0) FAIL("CSPRNG failure");
        memcpy(b + i * 4, &r, 4);
    }
#elif defined(__APPLE__)
    arc4random_buf(b, sizeof b);
#elif defined(__wasm__)
    static uint64_t wasm_rng = UINT64_C(0x9E3779B97F4A7C15);
    for (int i = 0; i < 2; ++i) {
        wasm_rng ^= wasm_rng >> 12;
        wasm_rng ^= wasm_rng << 25;
        wasm_rng ^= wasm_rng >> 27;
        uint64_t out = wasm_rng * UINT64_C(0x2545F4914F6CDD1D);
        memcpy(b + i * 8, &out, 8);
    }
#else
    int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
    if (fd < 0) FAIL("cannot open /dev/urandom");
    size_t got = 0;
    while (got < sizeof b) {
        ssize_t n = read(fd, b + got, sizeof b - got);
        if (n <= 0) {
            if (n < 0 && errno == EINTR) continue;
            close(fd);
            FAIL("cannot read /dev/urandom");
        }
        got += (size_t)n;
    }
    close(fd);
#endif
    b[7] = (uint8_t)((b[7] & 0x0Fu) | 0x40u);
    b[8] = (uint8_t)((b[8] & 0x3Fu) | 0x80u);
    Array *arr = csxx_array(16, 1, NULL);
    memcpy(arr->data, b, 16);
    return arr;
}

// Portable deterministic bytecode regex engine (UTF-8 / UTF-16 exact spans).
enum {
    RX_END = 0, RX_ANY, RX_CHAR, RX_CLASS, RX_SHORTHAND,
    RX_BOL, RX_EOL, RX_SOI, RX_EOI, RX_BOUNDARY,
    RX_SPLIT, RX_JMP, RX_SAVE
};
enum { RX_MAX_INST = 2048, RX_MAX_GROUPS = 16, RX_MAX_RANGES = 512, RX_STEP_LIMIT = 2000000 };

typedef struct {
    uint8_t op;
    uint8_t flag;
    int16_t a, b;
    uint32_t ch;
} RxInst;

typedef struct {
    uint32_t lo, hi;
} RxRange;

typedef struct {
    RxInst code[RX_MAX_INST];
    RxRange ranges[RX_MAX_RANGES];
    int ncode, nranges, ngroups, options;
    const char *err;
} RxProg;

static uint32_t rx_decode_utf8(const char *s, int len, int *pos, int *u16_step) {
    int i = *pos;
    unsigned char c = (unsigned char)s[i];
    if (c < 0x80) {
        *pos = i + 1;
        *u16_step = 1;
        return c;
    }
    uint32_t cp = 0;
    int extra = 0;
    if ((c & 0xE0) == 0xC0) { cp = c & 0x1Fu; extra = 1; }
    else if ((c & 0xF0) == 0xE0) { cp = c & 0x0Fu; extra = 2; }
    else if ((c & 0xF8) == 0xF0) { cp = c & 0x07u; extra = 3; }
    if (extra == 0 || i + extra >= len) {
        *pos = i + 1;
        *u16_step = 1;
        return c;
    }
    for (int k = 1; k <= extra; ++k) {
        cp = (cp << 6) | ((unsigned char)s[i + k] & 0x3Fu);
    }
    *pos = i + 1 + extra;
    *u16_step = cp > 0xFFFFu ? 2 : 1;
    return cp;
}

static uint32_t rx_fold(uint32_t cp, int icase) {
    if (!icase) return cp;
    if (cp >= 'A' && cp <= 'Z') return cp + 32;
    return cp;
}

static int rx_is_word(uint32_t cp) {
    return (cp >= 'a' && cp <= 'z') || (cp >= 'A' && cp <= 'Z') ||
           (cp >= '0' && cp <= '9') || cp == '_';
}

static int rx_is_space(uint32_t cp) {
    return cp == ' ' || cp == '\t' || cp == '\r' || cp == '\n' || cp == '\f' || cp == '\v';
}

static int rx_match_shorthand(uint8_t kind, uint32_t cp) {
    switch (kind) {
        case 'd': return cp >= '0' && cp <= '9';
        case 'D': return !(cp >= '0' && cp <= '9');
        case 'w': return rx_is_word(cp);
        case 'W': return !rx_is_word(cp);
        case 's': return rx_is_space(cp);
        case 'S': return !rx_is_space(cp);
        default: return 0;
    }
}

static int rx_emit(RxProg *p, uint8_t op, uint8_t flag, int16_t a, int16_t b, uint32_t ch) {
    if (p->ncode >= RX_MAX_INST) {
        p->err = "regex pattern too complex";
        return -1;
    }
    int idx = p->ncode++;
    p->code[idx] = (RxInst){op, flag, a, b, ch};
    return idx;
}

static int rx_hex(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return 10 + (c - 'a');
    if (c >= 'A' && c <= 'F') return 10 + (c - 'A');
    return -1;
}

static int rx_parse_escape(RxProg *p, const char *pat, int len, int *pos, uint32_t *out_cp, uint8_t *out_short) {
    *out_short = 0;
    if (*pos >= len) { p->err = "trailing backslash in regex"; return 0; }
    int u16 = 0;
    uint32_t c = rx_decode_utf8(pat, len, pos, &u16);
    switch (c) {
        case 'd': case 'D': case 'w': case 'W': case 's': case 'S':
            *out_short = (uint8_t)c;
            return 1;
        case 'n': *out_cp = '\n'; return 1;
        case 'r': *out_cp = '\r'; return 1;
        case 't': *out_cp = '\t'; return 1;
        case 'f': *out_cp = '\f'; return 1;
        case 'v': *out_cp = '\v'; return 1;
        case '0': *out_cp = 0; return 1;
        case 'x': {
            if (*pos + 2 > len) { p->err = "invalid \\x escape"; return 0; }
            int h1 = rx_hex(pat[*pos]), h2 = rx_hex(pat[*pos + 1]);
            if (h1 < 0 || h2 < 0) { p->err = "invalid \\x escape"; return 0; }
            *pos += 2;
            *out_cp = (uint32_t)((h1 << 4) | h2);
            return 1;
        }
        case 'u': {
            if (*pos + 4 > len) { p->err = "invalid \\u escape"; return 0; }
            uint32_t v = 0;
            for (int k = 0; k < 4; ++k) {
                int h = rx_hex(pat[*pos + k]);
                if (h < 0) { p->err = "invalid \\u escape"; return 0; }
                v = (v << 4) | (uint32_t)h;
            }
            *pos += 4;
            *out_cp = v;
            return 1;
        }
        default:
            *out_cp = c;
            return 1;
    }
}

static int rx_parse_alt(RxProg *p, const char *pat, int len, int *pos, int in_group);

static int rx_parse_class(RxProg *p, const char *pat, int len, int *pos) {
    uint8_t neg = 0;
    if (*pos < len && pat[*pos] == '^') { neg = 1; (*pos)++; }
    int start_range = p->nranges;
    int first = 1;
    while (*pos < len && (first || pat[*pos] != ']')) {
        first = 0;
        uint32_t lo = 0;
        uint8_t sh = 0;
        if (pat[*pos] == '\\') {
            (*pos)++;
            if (!rx_parse_escape(p, pat, len, pos, &lo, &sh)) return -1;
            if (sh) {
                if (p->nranges + 4 > RX_MAX_RANGES) { p->err = "regex class too large"; return -1; }
                if (sh == 'd') p->ranges[p->nranges++] = (RxRange){'0', '9'};
                else if (sh == 'w') {
                    p->ranges[p->nranges++] = (RxRange){'0', '9'};
                    p->ranges[p->nranges++] = (RxRange){'A', 'Z'};
                    p->ranges[p->nranges++] = (RxRange){'_', '_'};
                    p->ranges[p->nranges++] = (RxRange){'a', 'z'};
                } else if (sh == 's') {
                    p->ranges[p->nranges++] = (RxRange){'\t', '\r'};
                    p->ranges[p->nranges++] = (RxRange){' ', ' '};
                } else {
                    p->err = "negated shorthand inside character class unsupported";
                    return -1;
                }
                continue;
            }
        } else {
            int u16 = 0;
            lo = rx_decode_utf8(pat, len, pos, &u16);
        }
        uint32_t hi = lo;
        if (*pos + 1 < len && pat[*pos] == '-' && pat[*pos + 1] != ']') {
            (*pos)++;
            uint8_t sh2 = 0;
            if (pat[*pos] == '\\') {
                (*pos)++;
                if (!rx_parse_escape(p, pat, len, pos, &hi, &sh2) || sh2) {
                    if (!p->err) p->err = "invalid range in character class";
                    return -1;
                }
            } else {
                int u16 = 0;
                hi = rx_decode_utf8(pat, len, pos, &u16);
            }
            if (hi < lo) { p->err = "reversed range in character class"; return -1; }
        }
        if (p->nranges >= RX_MAX_RANGES) { p->err = "regex class too large"; return -1; }
        p->ranges[p->nranges++] = (RxRange){rx_fold(lo, p->options & 1), rx_fold(hi, p->options & 1)};
    }
    if (*pos >= len || pat[*pos] != ']') { p->err = "unterminated character class"; return -1; }
    (*pos)++;
    return rx_emit(p, RX_CLASS, neg, (int16_t)start_range, (int16_t)(p->nranges - start_range), 0);
}

static int rx_clone_atom(RxProg *p, int atom_start, int atom_end) {
    int count = atom_end - atom_start;
    if (p->ncode + count > RX_MAX_INST) {
        p->err = "regex quantifier expansion too large";
        return -1;
    }
    int base = p->ncode;
    for (int i = 0; i < count; ++i) {
        RxInst inst = p->code[atom_start + i];
        if (inst.op == RX_JMP || inst.op == RX_SPLIT) {
            inst.a = (int16_t)(inst.a - atom_start + base);
            if (inst.op == RX_SPLIT) inst.b = (int16_t)(inst.b - atom_start + base);
        }
        p->code[p->ncode++] = inst;
    }
    return base;
}

static void rx_apply_quant(RxProg *p, int atom_start, int min_rep, int max_rep, int lazy) {
    if (p->err) return;
    int orig_end = p->ncode;
    if (min_rep == 0 && max_rep == 0) {
        p->ncode = atom_start;
        return;
    }
    int cur_start = atom_start;
    for (int r = 1; r < min_rep; ++r) {
        cur_start = rx_clone_atom(p, atom_start, orig_end);
        if (p->err) return;
    }
    if (max_rep == -1) {
        if (min_rep == 0) {
            int atom_len = orig_end - atom_start;
            if (p->ncode + 2 > RX_MAX_INST) { p->err = "regex pattern too complex"; return; }
            memmove(&p->code[atom_start + 1], &p->code[atom_start], (size_t)atom_len * sizeof(RxInst));
            p->ncode++;
            for (int i = atom_start + 1; i < p->ncode; ++i) {
                if (p->code[i].op == RX_JMP || p->code[i].op == RX_SPLIT) {
                    p->code[i].a++;
                    if (p->code[i].op == RX_SPLIT) p->code[i].b++;
                }
            }
            int jmp = rx_emit(p, RX_JMP, 0, (int16_t)atom_start, 0, 0);
            if (jmp < 0) return;
            int after = p->ncode;
            p->code[atom_start] = (RxInst){
                RX_SPLIT, 0,
                (int16_t)(lazy ? after : atom_start + 1),
                (int16_t)(lazy ? atom_start + 1 : after), 0
            };
        } else {
            int split_target = cur_start;
            int after = p->ncode + 1;
            rx_emit(p, RX_SPLIT, 0,
                    (int16_t)(lazy ? after : split_target),
                    (int16_t)(lazy ? split_target : after), 0);
        }
    } else if (max_rep > min_rep) {
        int opt_count = max_rep - min_rep;
        int first_opt = min_rep == 0 ? 0 : 1;
        for (int r = 0; r < opt_count; ++r) {
            int s = (r == 0 && first_opt == 0) ? atom_start : rx_clone_atom(p, atom_start, orig_end);
            if (p->err) return;
            int len = p->ncode - s;
            if (p->ncode + 1 > RX_MAX_INST) { p->err = "regex pattern too complex"; return; }
            memmove(&p->code[s + 1], &p->code[s], (size_t)len * sizeof(RxInst));
            p->ncode++;
            for (int i = s + 1; i < p->ncode; ++i) {
                if (p->code[i].op == RX_JMP || p->code[i].op == RX_SPLIT) {
                    p->code[i].a++;
                    if (p->code[i].op == RX_SPLIT) p->code[i].b++;
                }
            }
            int after = p->ncode;
            p->code[s] = (RxInst){
                RX_SPLIT, 0,
                (int16_t)(lazy ? after : s + 1),
                (int16_t)(lazy ? s + 1 : after), 0
            };
        }
    }
}

static int rx_parse_seq(RxProg *p, const char *pat, int len, int *pos, int in_group) {
    while (*pos < len && !p->err) {
        char c = pat[*pos];
        if (c == '|') break;
        if (c == ')') {
            if (!in_group) { p->err = "unmatched ')' in regex"; return -1; }
            break;
        }
        int atom_start = p->ncode;
        int quantifiable = 1;
        if (c == '^') {
            (*pos)++;
            rx_emit(p, RX_BOL, 0, 0, 0, 0);
            quantifiable = 0;
        } else if (c == '$') {
            (*pos)++;
            rx_emit(p, RX_EOL, 0, 0, 0, 0);
            quantifiable = 0;
        } else if (c == '.') {
            (*pos)++;
            rx_emit(p, RX_ANY, 0, 0, 0, 0);
        } else if (c == '[') {
            (*pos)++;
            if (rx_parse_class(p, pat, len, pos) < 0) return -1;
        } else if (c == '(') {
            (*pos)++;
            int group_id = -1;
            if (*pos + 1 < len && pat[*pos] == '?' && pat[*pos + 1] == ':') {
                *pos += 2;
            } else if (*pos < len && pat[*pos] == '?') {
                p->err = "unsupported regex group modifier";
                return -1;
            } else {
                if (p->ngroups < RX_MAX_GROUPS) group_id = p->ngroups++;
            }
            if (group_id >= 0) rx_emit(p, RX_SAVE, 0, (int16_t)(group_id * 2), 0, 0);
            if (rx_parse_alt(p, pat, len, pos, 1) < 0) return -1;
            if (*pos >= len || pat[*pos] != ')') { p->err = "unterminated '(' in regex"; return -1; }
            (*pos)++;
            if (group_id >= 0) rx_emit(p, RX_SAVE, 0, (int16_t)(group_id * 2 + 1), 0, 0);
        } else if (c == '*' || c == '+' || c == '?' || c == '{') {
            p->err = "nothing to repeat in regex";
            return -1;
        } else if (c == '\\') {
            (*pos)++;
            if (*pos < len && (pat[*pos] == 'A' || pat[*pos] == 'z' || pat[*pos] == 'b' || pat[*pos] == 'B')) {
                char a = pat[(*pos)++];
                if (a == 'A') rx_emit(p, RX_SOI, 0, 0, 0, 0);
                else if (a == 'z') rx_emit(p, RX_EOI, 0, 0, 0, 0);
                else rx_emit(p, RX_BOUNDARY, a == 'B' ? 1 : 0, 0, 0, 0);
                quantifiable = 0;
            } else {
                uint32_t cp = 0;
                uint8_t sh = 0;
                if (!rx_parse_escape(p, pat, len, pos, &cp, &sh)) return -1;
                if (sh) rx_emit(p, RX_SHORTHAND, sh, 0, 0, 0);
                else rx_emit(p, RX_CHAR, 0, 0, 0, rx_fold(cp, p->options & 1));
            }
        } else {
            int u16 = 0;
            uint32_t cp = rx_decode_utf8(pat, len, pos, &u16);
            rx_emit(p, RX_CHAR, 0, 0, 0, rx_fold(cp, p->options & 1));
        }
        if (p->err) return -1;
        if (*pos < len) {
            char q = pat[*pos];
            int min_rep = -1, max_rep = -2;
            if (q == '*') { (*pos)++; min_rep = 0; max_rep = -1; }
            else if (q == '+') { (*pos)++; min_rep = 1; max_rep = -1; }
            else if (q == '?') { (*pos)++; min_rep = 0; max_rep = 1; }
            else if (q == '{') {
                int k = *pos + 1;
                int m = 0, has_m = 0;
                while (k < len && pat[k] >= '0' && pat[k] <= '9') {
                    has_m = 1;
                    m = m * 10 + (pat[k++] - '0');
                    if (m > 256) { p->err = "regex repetition count too large"; return -1; }
                }
                if (!has_m) { p->err = "invalid '{' quantifier in regex"; return -1; }
                int n = m;
                if (k < len && pat[k] == ',') {
                    k++;
                    if (k < len && pat[k] == '}') {
                        n = -1;
                    } else {
                        n = 0;
                        int has_n = 0;
                        while (k < len && pat[k] >= '0' && pat[k] <= '9') {
                            has_n = 1;
                            n = n * 10 + (pat[k++] - '0');
                            if (n > 256) { p->err = "regex repetition count too large"; return -1; }
                        }
                        if (!has_n || n < m) { p->err = "invalid '{m,n}' quantifier in regex"; return -1; }
                    }
                }
                if (k >= len || pat[k] != '}') { p->err = "unclosed '{' quantifier in regex"; return -1; }
                *pos = k + 1;
                min_rep = m;
                max_rep = n;
            }
            if (min_rep >= 0) {
                if (!quantifiable) { p->err = "cannot quantify anchor in regex"; return -1; }
                int lazy = 0;
                if (*pos < len && pat[*pos] == '?') { lazy = 1; (*pos)++; }
                rx_apply_quant(p, atom_start, min_rep, max_rep, lazy);
                if (p->err) return -1;
            }
        }
    }
    return 0;
}

static int rx_parse_alt(RxProg *p, const char *pat, int len, int *pos, int in_group) {
    int left_start = p->ncode;
    if (rx_parse_seq(p, pat, len, pos, in_group) < 0) return -1;
    while (*pos < len && pat[*pos] == '|') {
        (*pos)++;
        int left_len = p->ncode - left_start;
        if (p->ncode + 2 > RX_MAX_INST) { p->err = "regex pattern too complex"; return -1; }
        memmove(&p->code[left_start + 1], &p->code[left_start], (size_t)left_len * sizeof(RxInst));
        p->ncode++;
        for (int i = left_start + 1; i < p->ncode; ++i) {
            if (p->code[i].op == RX_JMP || p->code[i].op == RX_SPLIT) {
                p->code[i].a++;
                if (p->code[i].op == RX_SPLIT) p->code[i].b++;
            }
        }
        int jmp_idx = rx_emit(p, RX_JMP, 0, 0, 0, 0);
        if (jmp_idx < 0) return -1;
        int right_start = p->ncode;
        p->code[left_start] = (RxInst){RX_SPLIT, 0, (int16_t)(left_start + 1), (int16_t)right_start, 0};
        if (rx_parse_seq(p, pat, len, pos, in_group) < 0) return -1;
        p->code[jmp_idx].a = (int16_t)p->ncode;
    }
    return 0;
}

static int rx_compile(RxProg *p, const Text *pat, int32_t options) {
    memset(p, 0, sizeof *p);
    if (options & ~7) { p->err = "unsupported RegexOptions flag"; return 0; }
    p->options = options;
    p->ngroups = 1;
    int pos = 0;
    rx_emit(p, RX_SAVE, 0, 0, 0, 0);
    if (rx_parse_alt(p, pat->data, pat->bytes, &pos, 0) < 0 || p->err) return 0;
    if (pos != pat->bytes) { p->err = "unexpected token in regex"; return 0; }
    rx_emit(p, RX_SAVE, 0, 1, 0, 0);
    rx_emit(p, RX_END, 0, 0, 0, 0);
    return !p->err;
}

void csxx_regex_validate(void *pattern, int32_t options) {
    if (!pattern) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null regex pattern");
        return;
    }
    RxProg prog;
    if (!rx_compile(&prog, (const Text *)pattern, options)) {
        runtime_fault(FAULT_ARGUMENT, prog.err ? prog.err : "invalid regular expression");
    }
}

typedef struct {
    const RxProg *prog;
    const uint32_t *cps;
    const int32_t *u16_offs;
    int ncp;
    int32_t saves[RX_MAX_GROUPS * 2];
    int steps;
    int timed_out;
} RxExec;

static int rx_run(RxExec *ex, int pc, int sp) {
    for (;;) {
        if (++ex->steps > RX_STEP_LIMIT) {
            ex->timed_out = 1;
            return 0;
        }
        const RxInst *inst = &ex->prog->code[pc];
        switch (inst->op) {
            case RX_END:
                return 1;
            case RX_ANY: {
                if (sp >= ex->ncp) return 0;
                uint32_t cp = ex->cps[sp];
                if (!(ex->prog->options & 4) && cp == '\n') return 0;
                pc++;
                sp++;
                break;
            }
            case RX_CHAR: {
                if (sp >= ex->ncp) return 0;
                if (rx_fold(ex->cps[sp], ex->prog->options & 1) != inst->ch) return 0;
                pc++;
                sp++;
                break;
            }
            case RX_SHORTHAND: {
                if (sp >= ex->ncp) return 0;
                if (!rx_match_shorthand(inst->flag, ex->cps[sp])) return 0;
                pc++;
                sp++;
                break;
            }
            case RX_CLASS: {
                if (sp >= ex->ncp) return 0;
                uint32_t cp = rx_fold(ex->cps[sp], ex->prog->options & 1);
                int hit = 0;
                for (int i = 0; i < inst->b; ++i) {
                    RxRange r = ex->prog->ranges[inst->a + i];
                    if (cp >= r.lo && cp <= r.hi) { hit = 1; break; }
                }
                if (inst->flag) hit = !hit;
                if (!hit) return 0;
                pc++;
                sp++;
                break;
            }
            case RX_SOI:
                if (sp != 0) return 0;
                pc++;
                break;
            case RX_EOI:
                if (sp != ex->ncp) return 0;
                pc++;
                break;
            case RX_BOL:
                if (sp != 0 && (!(ex->prog->options & 2) || ex->cps[sp - 1] != '\n')) return 0;
                pc++;
                break;
            case RX_EOL:
                if (sp != ex->ncp && (!(ex->prog->options & 2) || ex->cps[sp] != '\n')) return 0;
                if (!(ex->prog->options & 2) && sp + 1 == ex->ncp && ex->cps[sp] == '\n') {
                    // C# '$' also matches right before a trailing '\n'.
                }
                pc++;
                break;
            case RX_BOUNDARY: {
                int left_w = sp > 0 && rx_is_word(ex->cps[sp - 1]);
                int right_w = sp < ex->ncp && rx_is_word(ex->cps[sp]);
                int is_b = left_w != right_w;
                if (inst->flag ? is_b : !is_b) return 0;
                pc++;
                break;
            }
            case RX_JMP:
                pc = inst->a;
                break;
            case RX_SPLIT: {
                int32_t backup[RX_MAX_GROUPS * 2];
                memcpy(backup, ex->saves, sizeof backup);
                if (rx_run(ex, inst->a, sp)) return 1;
                if (ex->timed_out) return 0;
                memcpy(ex->saves, backup, sizeof backup);
                pc = inst->b;
                break;
            }
            case RX_SAVE: {
                int slot = inst->a;
                int32_t prev = ex->saves[slot];
                ex->saves[slot] = ex->u16_offs[sp];
                if (rx_run(ex, pc + 1, sp)) return 1;
                ex->saves[slot] = prev;
                return 0;
            }
            default:
                return 0;
        }
    }
}

int32_t csxx_regex_match(void *pattern, int32_t options, void *input, int32_t start_u16, void *spans_arr) {
    if (!pattern || !input || !spans_arr) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null regex argument");
        return 0;
    }
    const Text *pat = (const Text *)pattern;
    const Text *txt = (const Text *)input;
    Array *spans = (Array *)spans_arr;
    RxProg prog;
    if (!rx_compile(&prog, pat, options)) {
        runtime_fault(FAULT_ARGUMENT, prog.err ? prog.err : "invalid regular expression");
        return 0;
    }
    int cap = txt->bytes + 1;
    uint32_t *cps = malloc((size_t)cap * sizeof(uint32_t));
    int32_t *u16s = malloc((size_t)(cap + 1) * sizeof(int32_t));
    if (!cps || !u16s) {
        free(cps);
        free(u16s);
        FAIL("out of memory");
    }
    int pos = 0, ncp = 0, u16 = 0, start_cp = -1;
    while (pos < txt->bytes) {
        if (u16 == start_u16 && start_cp < 0) start_cp = ncp;
        u16s[ncp] = u16;
        int step = 0;
        cps[ncp++] = rx_decode_utf8(txt->data, txt->bytes, &pos, &step);
        u16 += step;
    }
    u16s[ncp] = u16;
    if (start_u16 == u16) start_cp = ncp;
    if (start_cp < 0) {
        free(cps);
        free(u16s);
        runtime_fault(FAULT_RANGE, "regex start index splits a UTF-16 surrogate pair");
        return 0;
    }
    RxExec ex;
    ex.prog = &prog;
    ex.cps = cps;
    ex.u16_offs = u16s;
    ex.ncp = ncp;
    ex.steps = 0;
    ex.timed_out = 0;
    int matched = 0;
    for (int s = start_cp; s <= ncp; ++s) {
        for (int i = 0; i < RX_MAX_GROUPS * 2; ++i) ex.saves[i] = -1;
        if (rx_run(&ex, 0, s)) {
            matched = 1;
            break;
        }
        if (ex.timed_out) break;
    }
    free(cps);
    free(u16s);
    if (ex.timed_out) {
        runtime_fault(FAULT_RANGE, "regex match step limit exceeded");
        return 0;
    }
    if (!matched) return 0;
    int max_groups = spans->length / 2;
    int ng = prog.ngroups < max_groups ? prog.ngroups : max_groups;
    int32_t *dst = (int32_t *)spans->data;
    for (int g = 0; g < ng * 2; ++g) dst[g] = ex.saves[g];
    return ng;
}

void *csxx_env_get(void *variable) {
    const Text *name = (const Text *)variable;
    if (!name || !name->bytes || memchr(name->data, '\0', (size_t)name->bytes)) return NULL;
#ifdef _WIN32
    wchar_t *wname = to_wide(name);
    DWORD needed = GetEnvironmentVariableW(wname, NULL, 0);
    if (!needed) {
        free(wname);
        return NULL;
    }
    wchar_t *buf = malloc((size_t)needed * sizeof(wchar_t));
    if (!buf) FAIL("out of memory");
    DWORD len = GetEnvironmentVariableW(wname, buf, needed);
    free(wname);
    void *res = len ? from_wide(buf, (int)len) : csxx_string("", 0);
    free(buf);
    return res;
#else
    const char *val = getenv(name->data);
    if (!val) return NULL;
    return decode_utf8(val, (int64_t)strlen(val), 0);
#endif
}

void csxx_env_set(void *variable, void *value) {
    const Text *name = (const Text *)variable;
    const Text *val = (const Text *)value;
    if (!name || !name->bytes || memchr(name->data, '\0', (size_t)name->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid environment variable name");
        return;
    }
#ifdef _WIN32
    wchar_t *wname = to_wide(name);
    wchar_t *wval = val ? to_wide(val) : NULL;
    BOOL ok = SetEnvironmentVariableW(wname, wval);
    free(wname);
    free(wval);
    if (!ok) runtime_fault(FAULT_IO, "cannot set environment variable");
#elif defined(__wasm__)
    (void)val;
#else
    int rc = val ? setenv(name->data, val->data, 1) : unsetenv(name->data);
    if (rc != 0) runtime_fault(FAULT_IO, "cannot modify environment variable");
#endif
}

void *csxx_env_all(void) {
#ifdef _WIN32
    wchar_t *block = GetEnvironmentStringsW();
    if (!block) return text_array(0);
    int count = 0;
    for (const wchar_t *p = block; *p; p += wcslen(p) + 1) {
        const wchar_t *eq = wcschr(p, L'=');
        if (eq && eq != p) count++;
    }
    Array *arr = text_array(count * 2);
    int idx = 0;
    for (const wchar_t *p = block; *p; p += wcslen(p) + 1) {
        const wchar_t *eq = wcschr(p, L'=');
        if (eq && eq != p) {
            *(Text **)csxx_at(arr, idx++, sizeof(Text *)) = from_wide(p, (int)(eq - p));
            *(Text **)csxx_at(arr, idx++, sizeof(Text *)) = from_wide(eq + 1, (int)wcslen(eq + 1));
        }
    }
    FreeEnvironmentStringsW(block);
    return arr;
#elif defined(__wasm__)
    return text_array(0);
#else
#ifdef __APPLE__
    char **envp = *_NSGetEnviron();
#else
    char **envp = environ;
#endif
    if (!envp) return text_array(0);
    int count = 0;
    for (char **e = envp; *e; ++e) {
        const char *eq = strchr(*e, '=');
        if (eq && eq != *e) count++;
    }
    Array *arr = text_array(count * 2);
    int idx = 0;
    for (char **e = envp; *e; ++e) {
        const char *eq = strchr(*e, '=');
        if (eq && eq != *e) {
            Text *k = decode_utf8(*e, (int64_t)(eq - *e), 0);
            Text *v = decode_utf8(eq + 1, (int64_t)strlen(eq + 1), 0);
            *(Text **)csxx_at(arr, idx++, sizeof(Text *)) = k ? k : csxx_string("", 0);
            *(Text **)csxx_at(arr, idx++, sizeof(Text *)) = v ? v : csxx_string("", 0);
        }
    }
    return arr;
#endif
}

void *csxx_get_cwd(void) {
#ifdef _WIN32
    DWORD needed = GetCurrentDirectoryW(0, NULL);
    if (!needed) {
        runtime_fault(FAULT_IO, "cannot read current directory");
        return NULL;
    }
    wchar_t *buf = malloc((size_t)needed * sizeof(wchar_t));
    if (!buf) FAIL("out of memory");
    DWORD len = GetCurrentDirectoryW(needed, buf);
    void *res = len ? from_wide(buf, (int)len) : NULL;
    free(buf);
    if (!res) runtime_fault(FAULT_IO, "cannot read current directory");
    return res;
#elif defined(__wasm__)
    return csxx_string("/", 1);
#else
    char buf[4096];
    if (!getcwd(buf, sizeof buf)) {
        runtime_fault(FAULT_IO, "cannot read current directory");
        return NULL;
    }
    Text *res = decode_utf8(buf, (int64_t)strlen(buf), 0);
    if (!res) runtime_fault(FAULT_IO, "current directory is not valid UTF-8");
    return res;
#endif
}

void csxx_set_cwd(void *path) {
    const Text *dir = (const Text *)path;
    if (!dir || !dir->bytes || memchr(dir->data, '\0', (size_t)dir->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid directory path");
        return;
    }
#ifdef _WIN32
    wchar_t *wdir = to_wide(dir);
    BOOL ok = SetCurrentDirectoryW(wdir);
    free(wdir);
    if (!ok) runtime_fault(FAULT_IO, "cannot change current directory");
#elif defined(__wasm__)
    runtime_fault(FAULT_IO, "cannot change directory in wasm");
#else
    if (chdir(dir->data) != 0) {
        runtime_fault(errno == ENOENT ? FAULT_NOT_FOUND : FAULT_IO, "cannot change current directory");
    }
#endif
}

int64_t csxx_env_info(int32_t code) {
    switch (code) {
        case 0: {
#ifdef _WIN32
            SYSTEM_INFO si;
            GetSystemInfo(&si);
            return si.dwNumberOfProcessors > 0 ? (int64_t)si.dwNumberOfProcessors : 1;
#elif defined(__wasm__)
            return 1;
#else
            long n = sysconf(_SC_NPROCESSORS_ONLN);
            return n > 0 ? (int64_t)n : 1;
#endif
        }
        case 1: {
#ifdef _WIN32
            return (int64_t)GetCurrentProcessId();
#elif defined(__wasm__)
            return 1;
#else
            return (int64_t)getpid();
#endif
        }
        case 2:
#ifdef _WIN32
            return 1;
#else
            return 0;
#endif
        case 5:
            return csxx_timestamp() / INT64_C(1000000);
        case 7: {
#ifdef _WIN32
            SYSTEM_INFO si;
            GetSystemInfo(&si);
            return si.dwPageSize > 0 ? (int64_t)si.dwPageSize : 4096;
#elif defined(__wasm__)
            return 65536;
#else
            long pg = sysconf(_SC_PAGESIZE);
            return pg > 0 ? (int64_t)pg : 4096;
#endif
        }
        default:
            return 0;
    }
}

static _Thread_local int32_t csxx_last_pinvoke_error;

void csxx_capture_last_error(void) {
#ifdef _WIN32
    csxx_last_pinvoke_error = (int32_t)GetLastError();
#else
    csxx_last_pinvoke_error = (int32_t)errno;
#endif
}

int32_t csxx_get_last_error(void) {
    return csxx_last_pinvoke_error;
}

void csxx_set_last_error(int32_t err) {
    csxx_last_pinvoke_error = err;
}

int32_t csxx_get_system_error(void) {
#ifdef _WIN32
    return (int32_t)GetLastError();
#else
    return (int32_t)errno;
#endif
}

void csxx_set_system_error(int32_t err) {
#ifdef _WIN32
    SetLastError((DWORD)err);
#else
    errno = (int)err;
#endif
}

void *csxx_env_text(int32_t code) {
    if (code == 8) {
#ifdef _WIN32
        wchar_t buf[256];
        DWORD len = GetEnvironmentVariableW(L"USERNAME", buf, 256);
        if (len > 0 && len < 256) return from_wide(buf, (int)len);
        len = GetEnvironmentVariableW(L"USER", buf, 256);
        if (len > 0 && len < 256) return from_wide(buf, (int)len);
        return csxx_string("user", 4);
#elif defined(__wasm__)
        return csxx_string("wasm", 4);
#else
        const char *u = getenv("USER");
        if (!u || !*u) u = getenv("LOGNAME");
        if (u && *u) {
            Text *res = decode_utf8(u, (int64_t)strlen(u), 0);
            if (res) return res;
        }
        struct passwd pwd;
        struct passwd *pw_res = NULL;
        char pwbuf[1024];
        if (getpwuid_r(geteuid(), &pwd, pwbuf, sizeof pwbuf, &pw_res) == 0 && pw_res && pw_res->pw_name) {
            Text *res = decode_utf8(pw_res->pw_name, (int64_t)strlen(pw_res->pw_name), 0);
            if (res) return res;
        }
        return csxx_string("user", 4);
#endif
    }
    if (code == 9) {
#ifdef _WIN32
        wchar_t wbuf[32768];
        DWORD len = GetModuleFileNameW(NULL, wbuf, 32768);
        if (len > 0 && len < 32768) return from_wide(wbuf, (int)len);
        return NULL;
#elif defined(__wasm__)
        return NULL;
#elif defined(__APPLE__)
        char pathbuf[4096];
        uint32_t sz = (uint32_t)sizeof(pathbuf);
        if (_NSGetExecutablePath(pathbuf, &sz) == 0) {
            char *resolved = realpath(pathbuf, NULL);
            const char *use = resolved ? resolved : pathbuf;
            Text *res = decode_utf8(use, (int64_t)strlen(use), 0);
            free(resolved);
            if (res) return res;
        }
        return NULL;
#else
        char pathbuf[4096];
        ssize_t n = readlink("/proc/self/exe", pathbuf, sizeof(pathbuf) - 1);
        if (n > 0) {
            pathbuf[n] = '\0';
            Text *res = decode_utf8(pathbuf, (int64_t)n, 0);
            if (res) return res;
        }
        if (saved_argc > 0 && saved_argv && saved_argv[0] && *saved_argv[0]) {
            char *resolved = realpath(saved_argv[0], NULL);
            const char *use = resolved ? resolved : saved_argv[0];
            Text *res = decode_utf8(use, (int64_t)strlen(use), 0);
            free(resolved);
            if (res) return res;
        }
        return NULL;
#endif
    }
    if (code == 3) {
#ifdef _WIN32
        return csxx_string("Windows", 7);
#elif defined(__wasm__)
        return csxx_string("WebAssembly", 11);
#else
        struct utsname u;
        if (uname(&u) == 0) {
            char buf[256];
            int n = snprintf(buf, sizeof buf, "%s %s", u.sysname, u.release);
            if (n > 0) {
                if ((size_t)n >= sizeof buf) n = (int)(sizeof buf - 1);
                return csxx_string(buf, n);
            }
        }
        return csxx_string("Unix", 4);
#endif
    }
#ifdef _WIN32
    wchar_t name[MAX_COMPUTERNAME_LENGTH + 1];
    DWORD sz = MAX_COMPUTERNAME_LENGTH + 1;
    if (GetComputerNameW(name, &sz) && sz > 0) return from_wide(name, (int)sz);
    return csxx_string("localhost", 9);
#elif defined(__wasm__)
    return csxx_string("wasm", 4);
#else
    char host[256];
    if (gethostname(host, sizeof host - 1) == 0) {
        host[sizeof host - 1] = '\0';
        Text *res = decode_utf8(host, (int64_t)strlen(host), 0);
        if (res) return res;
    }
    return csxx_string("localhost", 9);
#endif
}

void *csxx_env_args(void) {
#ifdef _WIN32
    int count = 0;
    wchar_t **wide = CommandLineToArgvW(GetCommandLineW(), &count);
    if (!wide) return text_array(0);
    Array *arr = text_array(count);
    for (int i = 0; i < count; ++i) {
        *(Text **)csxx_at(arr, i, sizeof(Text *)) = from_wide(wide[i], (int)wcslen(wide[i]));
    }
    LocalFree(wide);
    return arr;
#else
    int count = saved_argc > 0 ? saved_argc : 0;
    Array *arr = text_array(count);
    for (int i = 0; i < count; ++i) {
        const char *s = saved_argv && saved_argv[i] ? saved_argv[i] : "";
        Text *t = decode_utf8(s, (int64_t)strlen(s), 0);
        *(Text **)csxx_at(arr, i, sizeof(Text *)) = t ? t : csxx_string("", 0);
    }
    return arr;
#endif
}

_Noreturn void csxx_env_exit(int32_t code) {
    fflush(NULL);
    exit((int)code);
}

int32_t csxx_process_run(void *file_obj, void *args_obj, void *cwd_obj, void *env_obj, void *out_obj) {
    const Text *file = (const Text *)file_obj;
    Array *args = (Array *)args_obj;
    const Text *cwd = (const Text *)cwd_obj;
    Array *env = (Array *)env_obj;
    Array *out_pair = (Array *)out_obj;
    if (!file || !args || !out_pair || out_pair->length < 2) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null process execution argument");
        return -1;
    }
    if (!file->bytes || memchr(file->data, '\0', (size_t)file->bytes)) {
        runtime_fault(FAULT_ARGUMENT, "invalid process executable path");
        return -1;
    }
#if defined(__wasm__)
    (void)cwd;
    (void)env;
    runtime_fault(FAULT_IO, "subprocesses are not supported on WebAssembly");
    return -1;
#elif defined(_WIN32)
    (void)env;
    Buffer cmd = {0};
    append_bytes(&cmd, "\"", 1);
    append_bytes(&cmd, file->data, (size_t)file->bytes);
    append_bytes(&cmd, "\"", 1);
    for (int32_t i = 0; i < args->length; ++i) {
        const Text *a = *(Text **)csxx_at(args, i, sizeof(Text *));
        append_bytes(&cmd, " \"", 2);
        for (int32_t j = 0; a && j < a->bytes; ++j) {
            if (a->data[j] == '"') append_bytes(&cmd, "\\\"", 2);
            else append_bytes(&cmd, &a->data[j], 1);
        }
        append_bytes(&cmd, "\"", 1);
    }
    Text *cmd_text = csxx_string(cmd.data ? cmd.data : "", (int64_t)cmd.size);
    free(cmd.data);
    wchar_t *wcmd = to_wide(cmd_text);
    wchar_t *wcwd = (cwd && cwd->bytes) ? to_wide(cwd) : NULL;
    SECURITY_ATTRIBUTES sa = {sizeof(SECURITY_ATTRIBUTES), NULL, TRUE};
    HANDLE out_r = NULL, out_w = NULL, err_r = NULL, err_w = NULL;
    if (!CreatePipe(&out_r, &out_w, &sa, 0) || !SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0) ||
        !CreatePipe(&err_r, &err_w, &sa, 0) || !SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0)) {
        if (out_r) CloseHandle(out_r);
        if (out_w) CloseHandle(out_w);
        if (err_r) CloseHandle(err_r);
        if (err_w) CloseHandle(err_w);
        free(wcmd);
        free(wcwd);
        runtime_fault(FAULT_IO, "cannot create process pipes");
        return -1;
    }
    STARTUPINFOW si;
    ZeroMemory(&si, sizeof si);
    si.cb = sizeof si;
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    si.hStdOutput = out_w;
    si.hStdError = err_w;
    PROCESS_INFORMATION pi;
    ZeroMemory(&pi, sizeof pi);
    BOOL started = CreateProcessW(NULL, wcmd, NULL, NULL, TRUE, 0, NULL, wcwd, &si, &pi);
    CloseHandle(out_w);
    CloseHandle(err_w);
    free(wcmd);
    free(wcwd);
    if (!started) {
        CloseHandle(out_r);
        CloseHandle(err_r);
        runtime_fault(FAULT_NOT_FOUND, "cannot start child process");
        return -1;
    }
    Buffer obuf = {0}, ebuf = {0};
    char tmp[4096];
    DWORD nread = 0;
    while (ReadFile(out_r, tmp, sizeof tmp, &nread, NULL) && nread > 0) append_bytes(&obuf, tmp, nread);
    while (ReadFile(err_r, tmp, sizeof tmp, &nread, NULL) && nread > 0) append_bytes(&ebuf, tmp, nread);
    CloseHandle(out_r);
    CloseHandle(err_r);
    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD exit_code = 1;
    GetExitCodeProcess(pi.hProcess, &exit_code);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);
    Text *ot = decode_utf8(obuf.data ? obuf.data : "", (int64_t)obuf.size, 0);
    Text *et = decode_utf8(ebuf.data ? ebuf.data : "", (int64_t)ebuf.size, 0);
    free(obuf.data);
    free(ebuf.data);
    *(Text **)csxx_at(out_pair, 0, sizeof(Text *)) = ot ? ot : csxx_string("", 0);
    *(Text **)csxx_at(out_pair, 1, sizeof(Text *)) = et ? et : csxx_string("", 0);
    return (int32_t)exit_code;
#else
    int out_pipe[2] = {-1, -1}, err_pipe[2] = {-1, -1}, status_pipe[2] = {-1, -1};
    if (pipe(out_pipe) != 0 || pipe(err_pipe) != 0 || pipe(status_pipe) != 0) {
        if (out_pipe[0] >= 0) { close(out_pipe[0]); close(out_pipe[1]); }
        if (err_pipe[0] >= 0) { close(err_pipe[0]); close(err_pipe[1]); }
        if (status_pipe[0] >= 0) { close(status_pipe[0]); close(status_pipe[1]); }
        runtime_fault(FAULT_IO, "cannot create process pipes");
        return -1;
    }
    fcntl(status_pipe[1], F_SETFD, FD_CLOEXEC);
    int argc_child = args->length + 1;
    char **argv_child = calloc((size_t)(argc_child + 1), sizeof(char *));
    if (!argv_child) FAIL("out of memory");
    argv_child[0] = (char *)file->data;
    for (int32_t i = 0; i < args->length; ++i) {
        const Text *a = *(Text **)csxx_at(args, i, sizeof(Text *));
        if (!a || memchr(a->data, '\0', (size_t)a->bytes)) {
            free(argv_child);
            close(out_pipe[0]); close(out_pipe[1]);
            close(err_pipe[0]); close(err_pipe[1]);
            close(status_pipe[0]); close(status_pipe[1]);
            runtime_fault(FAULT_ARGUMENT, "process argument contains NUL byte");
            return -1;
        }
        argv_child[i + 1] = (char *)a->data;
    }
    pid_t pid = fork();
    if (pid < 0) {
        free(argv_child);
        close(out_pipe[0]); close(out_pipe[1]);
        close(err_pipe[0]); close(err_pipe[1]);
        close(status_pipe[0]); close(status_pipe[1]);
        runtime_fault(FAULT_IO, "fork failed");
        return -1;
    }
    if (pid == 0) {
        close(out_pipe[0]);
        close(err_pipe[0]);
        close(status_pipe[0]);
        if (cwd && cwd->bytes > 0) {
            if (chdir(cwd->data) != 0) {
                int err = errno;
                (void)write(status_pipe[1], &err, sizeof err);
                _Exit(127);
            }
        }
        if (env) {
            for (int32_t i = 0; i + 1 < env->length; i += 2) {
                const Text *k = *(Text **)csxx_at(env, i, sizeof(Text *));
                const Text *v = *(Text **)csxx_at(env, i + 1, sizeof(Text *));
                if (k && k->bytes > 0) setenv(k->data, v ? v->data : "", 1);
            }
        }
        while (dup2(out_pipe[1], STDOUT_FILENO) < 0 && errno == EINTR) {}
        while (dup2(err_pipe[1], STDERR_FILENO) < 0 && errno == EINTR) {}
        close(out_pipe[1]);
        close(err_pipe[1]);
        execvp(file->data, argv_child);
        int err = errno;
        (void)write(status_pipe[1], &err, sizeof err);
        _Exit(127);
    }
    free(argv_child);
    close(out_pipe[1]);
    close(err_pipe[1]);
    close(status_pipe[1]);

    int exec_err = 0;
    ssize_t err_bytes = read(status_pipe[0], &exec_err, sizeof exec_err);
    close(status_pipe[0]);
    if (err_bytes == (ssize_t)sizeof exec_err && exec_err != 0) {
        close(out_pipe[0]);
        close(err_pipe[0]);
        int st = 0;
        while (waitpid(pid, &st, 0) < 0 && errno == EINTR) {}
        runtime_fault(exec_err == ENOENT ? FAULT_NOT_FOUND : FAULT_IO, "cannot execute child process");
        return -1;
    }

    Buffer obuf = {0}, ebuf = {0};
    struct pollfd pfds[2] = {
        {out_pipe[0], POLLIN, 0},
        {err_pipe[0], POLLIN, 0}
    };
    int open_fds = 2;
    char chunk[4096];
    while (open_fds > 0) {
        int rc = poll(pfds, 2, -1);
        if (rc < 0) {
            if (errno == EINTR) continue;
            break;
        }
        for (int k = 0; k < 2; ++k) {
            if (pfds[k].fd < 0) continue;
            if (pfds[k].revents & (POLLIN | POLLHUP | POLLERR)) {
                ssize_t n = read(pfds[k].fd, chunk, sizeof chunk);
                if (n > 0) {
                    append_bytes(k == 0 ? &obuf : &ebuf, chunk, (size_t)n);
                } else if (n == 0 || (n < 0 && errno != EINTR)) {
                    close(pfds[k].fd);
                    pfds[k].fd = -1;
                    open_fds--;
                }
            }
        }
    }
    if (pfds[0].fd >= 0) close(pfds[0].fd);
    if (pfds[1].fd >= 0) close(pfds[1].fd);

    int status = 0;
    while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {}
    Text *ot = decode_utf8(obuf.data ? obuf.data : "", (int64_t)obuf.size, 0);
    Text *et = decode_utf8(ebuf.data ? ebuf.data : "", (int64_t)ebuf.size, 0);
    free(obuf.data);
    free(ebuf.data);
    *(Text **)csxx_at(out_pair, 0, sizeof(Text *)) = ot ? ot : csxx_string("", 0);
    *(Text **)csxx_at(out_pair, 1, sizeof(Text *)) = et ? et : csxx_string("", 0);
    if (WIFEXITED(status)) return (int32_t)WEXITSTATUS(status);
    if (WIFSIGNALED(status)) return (int32_t)(128 + WTERMSIG(status));
    return -1;
#endif
}

static int valid_fs_path(const Text *p, int fault_on_bad) {
    if (!p) {
        if (fault_on_bad) runtime_fault(FAULT_NULL_ARGUMENT, "null path");
        return 0;
    }
    if (p->bytes == 0 || memchr(p->data, '\0', (size_t)p->bytes)) {
        if (fault_on_bad) runtime_fault(FAULT_ARGUMENT, "invalid path");
        return 0;
    }
    return 1;
}

void *csxx_path_full(void *path_obj) {
    const Text *p = (const Text *)path_obj;
    if (!valid_fs_path(p, 1)) return NULL;
#ifdef _WIN32
    wchar_t *wp = to_wide(p);
    DWORD needed = GetFullPathNameW(wp, 0, NULL, NULL);
    if (!needed) {
        free(wp);
        runtime_fault(FAULT_IO, "cannot resolve full path");
        return NULL;
    }
    wchar_t *buf = malloc((size_t)needed * sizeof(wchar_t));
    if (!buf) { free(wp); FAIL("out of memory"); }
    DWORD len = GetFullPathNameW(wp, needed, buf, NULL);
    free(wp);
    void *res = len ? from_wide(buf, (int)len) : NULL;
    free(buf);
    if (!res) runtime_fault(FAULT_IO, "cannot resolve full path");
    return res;
#elif defined(__wasm__)
    return path_obj;
#else
    char *combined = NULL;
    if (p->data[0] == '/') {
        combined = malloc((size_t)p->bytes + 1);
        if (!combined) FAIL("out of memory");
        memcpy(combined, p->data, (size_t)p->bytes);
        combined[p->bytes] = '\0';
    } else {
        char cwd[4096];
        if (!getcwd(cwd, sizeof cwd)) {
            runtime_fault(FAULT_IO, "cannot read current directory");
            return NULL;
        }
        size_t clen = strlen(cwd);
        combined = malloc(clen + 1 + (size_t)p->bytes + 1);
        if (!combined) FAIL("out of memory");
        memcpy(combined, cwd, clen);
        combined[clen] = '/';
        memcpy(combined + clen + 1, p->data, (size_t)p->bytes);
        combined[clen + 1 + (size_t)p->bytes] = '\0';
    }
    size_t max_len = strlen(combined) + 2;
    char *norm = malloc(max_len);
    const char **segs = malloc((max_len / 2 + 2) * sizeof(char *));
    size_t *seglens = malloc((max_len / 2 + 2) * sizeof(size_t));
    if (!norm || !segs || !seglens) FAIL("out of memory");
    size_t depth = 0;
    const char *cur = combined;
    while (*cur) {
        while (*cur == '/') ++cur;
        if (!*cur) break;
        const char *start = cur;
        while (*cur && *cur != '/') ++cur;
        size_t slen = (size_t)(cur - start);
        if (slen == 1 && start[0] == '.') continue;
        if (slen == 2 && start[0] == '.' && start[1] == '.') {
            if (depth > 0) --depth;
            continue;
        }
        segs[depth] = start;
        seglens[depth] = slen;
        ++depth;
    }
    size_t pos = 0;
    norm[pos++] = '/';
    for (size_t i = 0; i < depth; ++i) {
        if (i > 0) norm[pos++] = '/';
        memcpy(norm + pos, segs[i], seglens[i]);
        pos += seglens[i];
    }
    norm[pos] = '\0';
    Text *res = decode_utf8(norm, (int64_t)pos, 0);
    free(segs);
    free(seglens);
    free(norm);
    free(combined);
    if (!res) runtime_fault(FAULT_ARGUMENT, "path is not valid UTF-8");
    return res;
#endif
}

void *csxx_path_temp(void) {
#ifdef _WIN32
    wchar_t buf[MAX_PATH + 2];
    DWORD len = GetTempPathW(MAX_PATH + 1, buf);
    if (!len) {
        runtime_fault(FAULT_IO, "cannot locate temp directory");
        return NULL;
    }
    return from_wide(buf, (int)len);
#elif defined(__wasm__)
    return csxx_string("/tmp/", 5);
#else
    const char *env = getenv("TMPDIR");
    if (!env || !*env) env = "/tmp";
    size_t n = strlen(env);
    int has_sep = env[n - 1] == '/';
    char *buf = malloc(n + 2);
    if (!buf) FAIL("out of memory");
    memcpy(buf, env, n);
    if (!has_sep) buf[n++] = '/';
    buf[n] = '\0';
    Text *res = decode_utf8(buf, (int64_t)n, 0);
    free(buf);
    return res ? res : csxx_string("/tmp/", 5);
#endif
}

#if defined(__linux__) || defined(__APPLE__)
#include <sys/mman.h>

// Inspect the descriptor without seeking. Only import anonymous host
// memory with a known byte length. A DRM or other driver fd is opaque.
int32_t csharpx_map_shared_host_fd(int32_t fd, uint64_t bytes, void **address) {
    *address = NULL;
    if (fd < 0 || !bytes || bytes > PTRDIFF_MAX) return 1;
    int flags = fcntl(fd, F_GETFL);
    struct stat info;
    if (flags < 0 || fstat(fd, &info)) return 2;
    if ((flags & O_ACCMODE) != O_RDWR || !S_ISREG(info.st_mode) || info.st_nlink) return 3;
#ifdef __linux__
#if defined(F_GET_SEALS) && defined(F_SEAL_SHRINK)
    int seals = fcntl(fd, F_GET_SEALS);
    if (seals < 0 || !(seals & F_SEAL_SHRINK)) return 3;
    // Verify the size after the irreversible seal to exclude truncation
    // between the initial stat and the mapping.
    if (fstat(fd, &info)) return 2;
#else
    return 3;
#endif
#else
    // Darwin CPU model: the owner of an unlinked private descriptor
    // must maintain the backing size until all importers are done.
    if (info.st_mode & 077) return 3;
#endif
    if (info.st_size < 0 || (uint64_t)info.st_size != bytes) return 1;
    void *base = mmap(NULL, (size_t)bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (base == MAP_FAILED) return 4;
    if (!base) { munmap(base, (size_t)bytes); return 4; }
    *address = base;
    return 0;
}

int32_t csharpx_unmap_shared_host(void *address, uint64_t bytes) {
    return munmap(address, (size_t)bytes);
}

// Fixed-arity entry points for POSIX descriptor operations. On Darwin arm64
// the trailing arguments of open/fcntl use a different ABI from fixed args.
// Both private descriptors and returned duplicates are close-on-exec.
int32_t csharpx_anonymous_file(char *name, int32_t *reader) {
    *reader = -1;
#ifdef __linux__
    int w = mkostemp(name, O_CLOEXEC);
#else
    int w = mkstemp(name);
#endif
    if (w < 0) return -1;
    int r = open(name, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
    struct stat a, b;
    if (unlink(name) || r < 0 || fcntl(w, F_SETFD, FD_CLOEXEC) < 0 ||
        fstat(w, &a) || fstat(r, &b) || !S_ISREG(a.st_mode) ||
        a.st_nlink || a.st_dev != b.st_dev || a.st_ino != b.st_ino) {
        if (r >= 0) close(r);
        close(w);
        return -1;
    }
    *reader = r;
    return w;
}

int32_t csharpx_duplicate_reader(int32_t fd) {
    int r = fcntl(fd, F_DUPFD_CLOEXEC, 3);
    if (r < 0) return -1;
    struct stat st;
    if ((fcntl(r, F_GETFL) & O_ACCMODE) != O_RDONLY || fstat(r, &st) ||
        !S_ISREG(st.st_mode) || st.st_nlink || (st.st_mode & 077)) {
        close(r);
        return -1;
    }
    return r;
}

void csharpx_close_fd(int32_t fd) { if (fd >= 0) close(fd); }

int32_t csharpx_transfer_at(int32_t fd, int64_t offset, void *data, int32_t count, int32_t write_op) {
    if (offset < 0 || count < 0 || offset > INT64_MAX - count) return -1;
    uint8_t *p = data;
    while (count) {
        ssize_t n = write_op ? pwrite(fd, p, (size_t)count, offset)
                             : pread(fd, p, (size_t)count, offset);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return -1;
        count -= (int32_t)n;
        p += n;
        offset += n;
    }
    return 0;
}
#endif

void *csxx_path_temp_file(void) {
#ifdef _WIN32
    wchar_t dir[MAX_PATH + 2];
    wchar_t file[MAX_PATH + 2];
    if (!GetTempPathW(MAX_PATH + 1, dir) || !GetTempFileNameW(dir, L"tmp", 0, file)) {
        runtime_fault(FAULT_IO, "cannot create temporary file");
        return NULL;
    }
    return from_wide(file, (int)wcslen(file));
#elif defined(__wasm__)
    runtime_fault(FAULT_IO, "temporary files unavailable in wasm");
    return NULL;
#else
    Text *tmp_dir = csxx_path_temp();
    if (!tmp_dir) return NULL;
    const char suffix[] = "tmpXXXXXX";
    size_t len = (size_t)tmp_dir->bytes + sizeof suffix - 1;
    char *tmpl = malloc(len + 1);
    if (!tmpl) FAIL("out of memory");
    memcpy(tmpl, tmp_dir->data, (size_t)tmp_dir->bytes);
    memcpy(tmpl + tmp_dir->bytes, suffix, sizeof suffix);
    int fd = mkstemp(tmpl);
    if (fd < 0) {
        free(tmpl);
        runtime_fault(FAULT_IO, "cannot create temporary file");
        return NULL;
    }
    close(fd);
    Text *res = decode_utf8(tmpl, (int64_t)len, 0);
    free(tmpl);
    return res;
#endif
}

int32_t csxx_dir_exists(void *path_obj) {
    const Text *p = (const Text *)path_obj;
    if (!valid_fs_path(p, 0)) return 0;
#ifdef _WIN32
    wchar_t *wp = to_wide(p);
    DWORD attr = GetFileAttributesW(wp);
    free(wp);
    return attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY) != 0;
#elif defined(__wasm__)
    return 0;
#else
    struct stat st;
    return stat(p->data, &st) == 0 && S_ISDIR(st.st_mode);
#endif
}

void *csxx_dir_create(void *path_obj) {
    Text *full = csxx_path_full(path_obj);
    if (!full) return NULL;
#ifdef _WIN32
    wchar_t *wfull = to_wide(full);
    size_t wlen = wcslen(wfull);
    for (size_t i = 0; i <= wlen; ++i) {
        if (i > 0 && (wfull[i] == L'\\' || wfull[i] == L'/' || wfull[i] == L'\0')) {
            if (i == 2 && wfull[1] == L':') continue;
            wchar_t saved = wfull[i];
            wfull[i] = L'\0';
            DWORD attr = GetFileAttributesW(wfull);
            if (attr == INVALID_FILE_ATTRIBUTES) {
                if (!CreateDirectoryW(wfull, NULL) && GetLastError() != ERROR_ALREADY_EXISTS) {
                    free(wfull);
                    runtime_fault(FAULT_IO, "cannot create directory");
                    return NULL;
                }
            } else if (!(attr & FILE_ATTRIBUTE_DIRECTORY)) {
                free(wfull);
                runtime_fault(FAULT_IO, "a file with the same name already exists");
                return NULL;
            }
            wfull[i] = saved;
        }
    }
    free(wfull);
    return full;
#elif defined(__wasm__)
    runtime_fault(FAULT_IO, "cannot create directory in wasm");
    return NULL;
#else
    char *buf = malloc((size_t)full->bytes + 1);
    if (!buf) FAIL("out of memory");
    memcpy(buf, full->data, (size_t)full->bytes + 1);
    for (int32_t i = 1; i <= full->bytes; ++i) {
        if (buf[i] == '/' || buf[i] == '\0') {
            char saved = buf[i];
            buf[i] = '\0';
            struct stat st;
            if (stat(buf, &st) != 0) {
                if (mkdir(buf, 0777) != 0 && errno != EEXIST) {
                    free(buf);
                    runtime_fault(FAULT_IO, "cannot create directory");
                    return NULL;
                }
            } else if (!S_ISDIR(st.st_mode)) {
                free(buf);
                runtime_fault(FAULT_IO, "a file with the same name already exists");
                return NULL;
            }
            buf[i] = saved;
        }
    }
    free(buf);
    return full;
#endif
}

#if !defined(_WIN32) && !defined(__wasm__)
static int remove_tree_posix(const char *path) {
    struct stat st;
    if (lstat(path, &st) != 0) return -1;
    if (!S_ISDIR(st.st_mode)) return unlink(path);
    DIR *d = opendir(path);
    if (!d) return -1;
    size_t plen = strlen(path);
    struct dirent *ent;
    int rc = 0;
    while ((ent = readdir(d)) != NULL) {
        if (!strcmp(ent->d_name, ".") || !strcmp(ent->d_name, "..")) continue;
        size_t nlen = strlen(ent->d_name);
        char *child = malloc(plen + 1 + nlen + 1);
        if (!child) { closedir(d); FAIL("out of memory"); }
        memcpy(child, path, plen);
        child[plen] = '/';
        memcpy(child + plen + 1, ent->d_name, nlen + 1);
        if (remove_tree_posix(child) != 0) rc = -1;
        free(child);
        if (rc != 0) break;
    }
    closedir(d);
    if (rc == 0) rc = rmdir(path);
    return rc;
}
#elif defined(_WIN32)
static int remove_tree_win32(const wchar_t *wpath) {
    DWORD attr = GetFileAttributesW(wpath);
    if (attr == INVALID_FILE_ATTRIBUTES) return -1;
    if (!(attr & FILE_ATTRIBUTE_DIRECTORY)) return DeleteFileW(wpath) ? 0 : -1;
    size_t plen = wcslen(wpath);
    wchar_t *pattern = malloc((plen + 4) * sizeof(wchar_t));
    if (!pattern) FAIL("out of memory");
    memcpy(pattern, wpath, plen * sizeof(wchar_t));
    size_t pos = plen;
    if (pos > 0 && pattern[pos - 1] != L'\\' && pattern[pos - 1] != L'/') pattern[pos++] = L'\\';
    pattern[pos++] = L'*';
    pattern[pos] = L'\0';
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(pattern, &fd);
    free(pattern);
    int rc = 0;
    if (h != INVALID_HANDLE_VALUE) {
        do {
            if (!wcscmp(fd.cFileName, L".") || !wcscmp(fd.cFileName, L"..")) continue;
            size_t clen = wcslen(fd.cFileName);
            wchar_t *child = malloc((plen + clen + 3) * sizeof(wchar_t));
            if (!child) { FindClose(h); FAIL("out of memory"); }
            memcpy(child, wpath, plen * sizeof(wchar_t));
            size_t cp = plen;
            if (cp > 0 && child[cp - 1] != L'\\' && child[cp - 1] != L'/') child[cp++] = L'\\';
            memcpy(child + cp, fd.cFileName, (clen + 1) * sizeof(wchar_t));
            if (remove_tree_win32(child) != 0) rc = -1;
            free(child);
        } while (rc == 0 && FindNextFileW(h, &fd));
        FindClose(h);
    }
    if (rc == 0 && !RemoveDirectoryW(wpath)) rc = -1;
    return rc;
}
#endif

void csxx_dir_delete(void *path_obj, int32_t recursive) {
    const Text *p = (const Text *)path_obj;
    if (!valid_fs_path(p, 1)) return;
#ifdef _WIN32
    wchar_t *wp = to_wide(p);
    DWORD attr = GetFileAttributesW(wp);
    if (attr == INVALID_FILE_ATTRIBUTES || !(attr & FILE_ATTRIBUTE_DIRECTORY)) {
        free(wp);
        runtime_fault(FAULT_IO, "directory not found");
        return;
    }
    int ok = recursive ? (remove_tree_win32(wp) == 0) : (RemoveDirectoryW(wp) != 0);
    free(wp);
    if (!ok) runtime_fault(FAULT_IO, "cannot delete directory");
#elif defined(__wasm__)
    (void)recursive;
    runtime_fault(FAULT_IO, "cannot delete directory in wasm");
#else
    struct stat st;
    if (stat(p->data, &st) != 0 || !S_ISDIR(st.st_mode)) {
        runtime_fault(FAULT_IO, "directory not found");
        return;
    }
    int ok = recursive ? (remove_tree_posix(p->data) == 0) : (rmdir(p->data) == 0);
    if (!ok) runtime_fault(FAULT_IO, "cannot delete directory");
#endif
}

void *csxx_dir_list(void *path_obj, int32_t mode) {
    const Text *p = (const Text *)path_obj;
    if (!valid_fs_path(p, 1)) return NULL;
#ifdef _WIN32
    wchar_t *wp = to_wide(p);
    DWORD attr = GetFileAttributesW(wp);
    if (attr == INVALID_FILE_ATTRIBUTES || !(attr & FILE_ATTRIBUTE_DIRECTORY)) {
        free(wp);
        runtime_fault(FAULT_IO, "directory not found");
        return NULL;
    }
    size_t plen = wcslen(wp);
    wchar_t *pattern = malloc((plen + 4) * sizeof(wchar_t));
    if (!pattern) { free(wp); FAIL("out of memory"); }
    memcpy(pattern, wp, plen * sizeof(wchar_t));
    size_t pos = plen;
    if (pos > 0 && pattern[pos - 1] != L'\\' && pattern[pos - 1] != L'/') pattern[pos++] = L'\\';
    pattern[pos++] = L'*';
    pattern[pos] = L'\0';
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileW(pattern, &fd);
    free(pattern);
    int32_t cap = 16, count = 0;
    wchar_t **items = malloc((size_t)cap * sizeof(wchar_t *));
    if (!items) { free(wp); FAIL("out of memory"); }
    if (h != INVALID_HANDLE_VALUE) {
        do {
            if (!wcscmp(fd.cFileName, L".") || !wcscmp(fd.cFileName, L"..")) continue;
            int is_dir = (fd.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
            if ((mode == 1 && is_dir) || (mode == 2 && !is_dir)) continue;
            if (count == cap) {
                cap *= 2;
                wchar_t **grown = realloc(items, (size_t)cap * sizeof(wchar_t *));
                if (!grown) FAIL("out of memory");
                items = grown;
            }
            size_t clen = wcslen(fd.cFileName);
            wchar_t *joined = malloc((plen + clen + 3) * sizeof(wchar_t));
            if (!joined) FAIL("out of memory");
            memcpy(joined, wp, plen * sizeof(wchar_t));
            size_t jp = plen;
            if (jp > 0 && joined[jp - 1] != L'\\' && joined[jp - 1] != L'/') joined[jp++] = L'\\';
            memcpy(joined + jp, fd.cFileName, (clen + 1) * sizeof(wchar_t));
            items[count++] = joined;
        } while (FindNextFileW(h, &fd));
        FindClose(h);
    }
    free(wp);
    Array *arr = text_array(count);
    Text **out = (Text **)arr->data;
    for (int32_t i = 0; i < count; ++i) {
        Text *t = from_wide(items[i], (int)wcslen(items[i]));
        out[i] = t ? t : csxx_string("", 0);
        free(items[i]);
    }
    free(items);
    return arr;
#elif defined(__wasm__)
    (void)mode;
    runtime_fault(FAULT_IO, "cannot list directory in wasm");
    return NULL;
#else
    DIR *d = opendir(p->data);
    if (!d) {
        runtime_fault(FAULT_IO, "directory not found");
        return NULL;
    }
    int32_t cap = 16, count = 0;
    char **items = malloc((size_t)cap * sizeof(char *));
    if (!items) { closedir(d); FAIL("out of memory"); }
    int has_sep = p->bytes > 0 && p->data[p->bytes - 1] == '/';
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (!strcmp(ent->d_name, ".") || !strcmp(ent->d_name, "..")) continue;
        size_t nlen = strlen(ent->d_name);
        size_t jlen = (size_t)p->bytes + (has_sep ? 0 : 1) + nlen;
        char *joined = malloc(jlen + 1);
        if (!joined) { closedir(d); FAIL("out of memory"); }
        memcpy(joined, p->data, (size_t)p->bytes);
        size_t jp = (size_t)p->bytes;
        if (!has_sep) joined[jp++] = '/';
        memcpy(joined + jp, ent->d_name, nlen + 1);
        if (mode != 0) {
            struct stat st;
            if (stat(joined, &st) != 0) { free(joined); continue; }
            int is_dir = S_ISDIR(st.st_mode);
            if ((mode == 1 && is_dir) || (mode == 2 && !is_dir)) { free(joined); continue; }
        }
        if (count == cap) {
            cap *= 2;
            char **grown = realloc(items, (size_t)cap * sizeof(char *));
            if (!grown) FAIL("out of memory");
            items = grown;
        }
        items[count++] = joined;
    }
    closedir(d);
    Array *arr = text_array(count);
    Text **out = (Text **)arr->data;
    for (int32_t i = 0; i < count; ++i) {
        Text *t = decode_utf8(items[i], (int64_t)strlen(items[i]), 0);
        out[i] = t ? t : csxx_string("", 0);
        free(items[i]);
    }
    free(items);
    return arr;
#endif
}

void csxx_file_delete(void *path_obj) {
    const Text *p = (const Text *)path_obj;
    if (!valid_fs_path(p, 1)) return;
#ifdef _WIN32
    wchar_t *wp = to_wide(p);
    DWORD attr = GetFileAttributesW(wp);
    if (attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY)) {
        free(wp);
        runtime_fault(FAULT_ACCESS, "cannot File.Delete a directory");
        return;
    }
    if (!DeleteFileW(wp)) {
        DWORD err = GetLastError();
        free(wp);
        if (err == ERROR_FILE_NOT_FOUND) return;
        runtime_fault(err == ERROR_ACCESS_DENIED ? FAULT_ACCESS : FAULT_IO, "cannot delete file");
        return;
    }
    free(wp);
#elif defined(__wasm__)
    runtime_fault(FAULT_IO, "cannot delete file in wasm");
#else
    struct stat st;
    if (stat(p->data, &st) == 0 && S_ISDIR(st.st_mode)) {
        runtime_fault(FAULT_ACCESS, "cannot File.Delete a directory");
        return;
    }
    if (unlink(p->data) != 0 && errno != ENOENT) {
        runtime_fault(errno == EACCES || errno == EPERM ? FAULT_ACCESS : FAULT_IO, "cannot delete file");
    }
#endif
}

void csxx_fs_move(void *src_obj, void *dst_obj, int32_t overwrite) {
    const Text *src = (const Text *)src_obj;
    const Text *dst = (const Text *)dst_obj;
    if (!valid_fs_path(src, 1) || !valid_fs_path(dst, 1)) return;
#ifdef _WIN32
    wchar_t *ws = to_wide(src);
    wchar_t *wd = to_wide(dst);
    DWORD flags = MOVEFILE_COPY_ALLOWED | (overwrite ? MOVEFILE_REPLACE_EXISTING : 0);
    BOOL ok = MoveFileExW(ws, wd, flags);
    DWORD err = ok ? 0 : GetLastError();
    free(ws);
    free(wd);
    if (!ok) {
        runtime_fault(err == ERROR_FILE_NOT_FOUND ? FAULT_NOT_FOUND : FAULT_IO, "cannot move path");
    }
#elif defined(__wasm__)
    (void)overwrite;
    runtime_fault(FAULT_IO, "cannot move path in wasm");
#else
    struct stat st;
    if (stat(src->data, &st) != 0) {
        runtime_fault(FAULT_NOT_FOUND, "source path not found");
        return;
    }
    if (!overwrite && stat(dst->data, &st) == 0) {
        runtime_fault(FAULT_IO, "destination path already exists");
        return;
    }
    if (rename(src->data, dst->data) != 0) {
        runtime_fault(FAULT_IO, "cannot move path");
    }
#endif
}

void csxx_file_copy(void *src_obj, void *dst_obj, int32_t overwrite) {
    const Text *src = (const Text *)src_obj;
    const Text *dst = (const Text *)dst_obj;
    if (!valid_fs_path(src, 1) || !valid_fs_path(dst, 1)) return;
#ifdef _WIN32
    wchar_t *ws = to_wide(src);
    wchar_t *wd = to_wide(dst);
    BOOL ok = CopyFileW(ws, wd, !overwrite);
    DWORD err = ok ? 0 : GetLastError();
    free(ws);
    free(wd);
    if (!ok) {
        runtime_fault(err == ERROR_FILE_NOT_FOUND ? FAULT_NOT_FOUND : FAULT_IO, "cannot copy file");
    }
#elif defined(__wasm__)
    (void)overwrite;
    runtime_fault(FAULT_IO, "cannot copy file in wasm");
#else
    int in_fd = open(src->data, O_RDONLY | O_CLOEXEC);
    if (in_fd < 0) {
        runtime_fault(errno == ENOENT ? FAULT_NOT_FOUND : FAULT_IO, "cannot open source file");
        return;
    }
    struct stat st;
    if (fstat(in_fd, &st) != 0 || S_ISDIR(st.st_mode)) {
        close(in_fd);
        runtime_fault(FAULT_IO, "source path is not a regular file");
        return;
    }
    int out_flags = O_WRONLY | O_CREAT | O_CLOEXEC | (overwrite ? O_TRUNC : O_EXCL);
    int out_fd = open(dst->data, out_flags, st.st_mode & 0777);
    if (out_fd < 0) {
        close(in_fd);
        runtime_fault(FAULT_IO, "cannot open destination file");
        return;
    }
    char buf[32768];
    int failed = 0;
    while (1) {
        ssize_t n = read(in_fd, buf, sizeof buf);
        if (n < 0) {
            if (errno == EINTR) continue;
            failed = 1;
            break;
        }
        if (n == 0) break;
        ssize_t off = 0;
        while (off < n) {
            ssize_t w = write(out_fd, buf + off, (size_t)(n - off));
            if (w < 0) {
                if (errno == EINTR) continue;
                failed = 1;
                break;
            }
            off += w;
        }
        if (failed) break;
    }
    close(in_fd);
    if (close(out_fd) != 0) failed = 1;
    if (failed) runtime_fault(FAULT_IO, "file copy failed");
#endif
}

void *csxx_read_lines(void *path_obj) {
    Text *text = csxx_read_file(path_obj);
    if (!text) return NULL;
    int32_t count = 0;
    for (int32_t i = 0; i < text->bytes; ++i) {
        char c = text->data[i];
        if (c == '\r' || (c == '\n' && (!i || text->data[i - 1] != '\r'))) ++count;
    }
    if (text->bytes && text->data[text->bytes - 1] != '\n' && text->data[text->bytes - 1] != '\r') {
        ++count;
    }
    Array *lines = text_array(count);
    Text **rows = (Text **)lines->data;
    int32_t start = 0;
    for (int32_t n = 0; n < count; ++n) {
        int32_t end = start;
        while (end < text->bytes && text->data[end] != '\r' && text->data[end] != '\n') ++end;
        rows[n] = csxx_string(text->data + start, end - start);
        start = end;
        if (start < text->bytes && text->data[start] == '\r') ++start;
        if (start < text->bytes && text->data[start] == '\n') ++start;
    }
    return lines;
}

void csxx_write_lines(void *path_obj, void *lines_obj, int32_t append) {
    const Text *p = (const Text *)path_obj;
    if (!valid_fs_path(p, 1)) return;
    Array *array = lines_obj;
    if (!array) {
        runtime_fault(FAULT_NULL_ARGUMENT, "null lines array");
        return;
    }
#ifdef _WIN32
    const char nl[] = "\r\n";
    const size_t nl_len = 2;
#else
    const char nl[] = "\n";
    const size_t nl_len = 1;
#endif
    Text **rows = (Text **)array->data;
    int64_t total = 0;
    for (int32_t i = 0; i < array->length; ++i) {
        total += (int64_t)nl_len + (rows[i] ? rows[i]->bytes : 0);
    }
    Text *joined = new_text(total);
    char *dst = joined->data;
    int32_t units = 0;
    for (int32_t i = 0; i < array->length; ++i) {
        if (rows[i] && rows[i]->bytes) {
            memcpy(dst, rows[i]->data, (size_t)rows[i]->bytes);
            dst += rows[i]->bytes;
            units += rows[i]->units;
        }
        memcpy(dst, nl, nl_len);
        dst += nl_len;
        units += (int32_t)nl_len;
    }
    joined->units = units;
    csxx_write_file(path_obj, joined, append);
}
