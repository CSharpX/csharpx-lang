// Control native I/O progress and precise GC roots. Neither observing a
// cancelled token nor collecting the submitting task retires the I/O proxy.
#define CSXX_TASKS 1
#define CSXX_TEST_TASKS 1
#define CSXX_FILES 1
#define CSXX_STREAMS 1
#include "../../runtime/csxx.c"
#include <assert.h>

static atomic_int reading, proceed;
static Array *shutdown_buffer;
static atomic_int last_proxy;

static size_t paused_read(void *data, size_t width, size_t count, FILE *file) {
    atomic_store(&reading, 1);
    while (shutdown_buffer ? atomic_load(&shutdown_buffer->owners) > 1 : !atomic_load(&proceed)) {
        struct timespec wait = {0, 1000000};
        nanosleep(&wait, NULL);
    }
    if (shutdown_buffer) atomic_store(&last_proxy, 1);
    return fread(data, width, count, file);
}

// Force an interrupted POSIX sync followed by success, then an I/O
// failure. Only the descriptor operation is replaced in this translation
// unit. Buffered flush and async flush must never reach this hook.
static int sync_calls;
static int controlled_sync(int fd) {
    assert(fd >= 0);
    ++sync_calls;
#ifndef _WIN32
    if (sync_calls == 1) {
        errno = EINTR;
        return -1;
    }
    if (sync_calls == 2) return 0;
#else
    if (sync_calls == 1) return 0;
#endif
    errno = EIO;
    return -1;
}

// Pause inside the worker's read, after submission and token checks.
#ifdef _WIN32
#define _commit controlled_sync
#else
#define fsync controlled_sync
#endif
#define fread paused_read
#include "../../runtime/streams.c"
#undef fread
#ifdef _WIN32
#undef _commit
#else
#undef fsync
#endif
#include "../../runtime/tasks.c"
#include "../../runtime/groups.c"
#include "../../runtime/files.c"
#include "../../runtime/stream_async.c"

static uint64_t tags[FAULT_COUNT];

static void expect(uint64_t tag) {
    assert(csxx_pending && ((Instance *)csxx_pending)->class_tag == tag);
    csxx_pending = NULL;
}

static void drain(void) {
    lock_pool();
    while (pool.outstanding) wait_for(&space);
    unlock_pool();
}

static void checked_buffers(Frame *frame) {
    csxx_pool_check(NULL);
    csxx_pool_check(csxx_array(4, 1, NULL));
    assert(!csxx_pending);
    assert(!csxx_pool_rent(-1));
    expect(tags[FAULT_RANGE]);
    csxx_pool_return(NULL, 1);
    expect(tags[FAULT_NULL_ARGUMENT]);
    csxx_pool_return(csxx_array(1, 1, NULL), 0);
    expect(tags[FAULT_ARGUMENT]);
    csxx_pool_return(csxx_matrix(1, 2, 1, NULL), 0);
    expect(tags[FAULT_ARGUMENT]);

    Array *empty = csxx_pool_rent(0);
    assert(empty->length == 0);
    csxx_pool_return(empty, 0);
    Array *huge = csxx_pool_rent(POOL_MAX + 1);
    assert(huge->length == POOL_MAX + 1);
    csxx_pool_return(huge, 0);
    csxx_gc_collect(NULL);
    assert(!byte_pool.retained);

    Array *a = csxx_pool_rent(17);
    assert(a->length == 32);
    unsigned char *lease = csxx_span_data(a);
    memset(lease, 42, 32);
    csxx_pool_return(a, 1);
    assert(!csxx_pending);
    csxx_pool_return(a, 1);
    expect(tags[FAULT_DISPOSED]);
    csxx_pool_check(a);
    expect(tags[FAULT_DISPOSED]);
    assert(!csxx_at(a, 0, 1));
    expect(tags[FAULT_DISPOSED]);
    assert(!csxx_span_data(a));
    expect(tags[FAULT_DISPOSED]);
    assert(!csxx_decode_utf8(a, 0, 1));
    expect(tags[FAULT_DISPOSED]);

    frame->count = 1;
    frame->roots[0] = a;
    csxx_gc_collect(frame);
    assert(!byte_pool.retained && csxx_pool_rent(32) != a);
    for (size_t i = 0; i < 32; ++i) assert(lease[i] == 42);
    uintptr_t original = (uintptr_t)a;
    uint32_t identity = a->object.identity;
    csxx_gc_collect(NULL);
    if (!stress) {
        assert(byte_pool.retained == sizeof(Array) + 32);
        Array *b = csxx_pool_rent(20);
        assert((uintptr_t)b == original && b->object.identity != identity);
        for (int i = 0; i < 32; ++i) assert(!b->data[i]);
        csxx_gc_collect(NULL); // No explicit return. Never silently return it.
    }
    assert(!byte_pool.retained);
}

static StreamHandle *sample(void) {
    StreamHandle *handle = allocate(sizeof(StreamHandle), GC_STREAM);
    atomic_init(&handle->owners, 1);
    handle->file = tmpfile();
    assert(handle->file && fwrite("xyz", 1, 3, handle->file) == 3);
    rewind(handle->file);
    return handle;
}

static void check_sync(void) {
    StreamHandle *handle = sample();
    handle->direction = 2;
    csxx_stream_flush(handle);
    assert(!sync_calls && !csxx_pending);
    csxx_stream_sync(handle);
#ifdef _WIN32
    assert(sync_calls == 1);
#else
    assert(sync_calls == 2);
#endif
    assert(!csxx_pending);
    handle->direction = 1;
    csxx_stream_sync(handle);
    expect(tags[FAULT_IO]);
    csxx_stream_close(handle);
}

enum { CANCELED = 99 };

static void rejection(StreamHandle *file, Array *buffer) {
    // The caller has already filled the one available slot.
    Array *cursor = csxx_array(3, 8, NULL);
    lock_pool();
    int old = pool.max_jobs;
    pool.max_jobs = 1;
    unlock_pool();
    assert(!csxx_stream_transfer(STREAM_READ, file, cursor, buffer, NULL, NULL, NULL, 0, 1, NULL, CANCELED));
    assert(!csxx_stream_busy(cursor) && atomic_load(&file->owners) == 1);
    assert(atomic_load(&buffer->owners) == 1);
    lock_pool();
    pool.max_jobs = old;
    unlock_pool();
}

static void paused_transfer(Frame *frame, int cancel, int abandon) {
    atomic_store(&reading, 0);
    atomic_store(&proceed, 0);
    StreamHandle *file = sample();
    Array *cursor = csxx_array(3, 8, NULL);
    Array *buffer = csxx_pool_rent(64);
    unsigned char *lease = csxx_span_data(buffer);
    uintptr_t original = (uintptr_t)buffer;
    memset(lease, 55, 64);
    CancelToken *token = csxx_cancel_new(1);
    Task *task = csxx_stream_transfer(STREAM_READ, file, cursor, buffer, NULL, NULL, NULL, 7, 16, token, CANCELED);
    assert(task);
    while (!atomic_load(&reading)) csxx_sleep(1);
    assert(csxx_stream_busy(cursor) && !csxx_stream_slot(cursor, 0));
    assert(atomic_load(&buffer->owners) == 2 && atomic_load(&file->owners) == 2);
    rejection(sample(), csxx_pool_rent(64));
    if (cancel) csxx_cancel(token);
    csxx_pool_return(buffer, 1);
    assert(!csxx_pending && !csxx_task_ready(task));

    // In the abandoned case the file, handle, buffer, token and cursor
    // have all lost their original GC roots. Only the worker retains them.
    frame->count = abandon ? 0 : 4;
    frame->roots[0] = task;
    frame->roots[1] = file;
    frame->roots[2] = buffer;
    frame->roots[3] = cursor;
    csxx_gc_collect(frame);
    assert(atomic_load(&buffer->owners) == (size_t)(abandon ? 1 : 2));
    assert(lease[7] == 55);
    Array *replacement = csxx_pool_rent(64);
    assert((uintptr_t)replacement != original);
    memset(replacement->data, 91, 64);
    atomic_store(&proceed, 1);

    if (!abandon) {
        for (int i = 0; i < 2; ++i) {
            uint64_t n = csxx_task_wait(task);
            if (cancel) expect(CANCELED);
            else assert(!csxx_pending && n == 3);
        }
        assert(!csxx_stream_busy(cursor) && *stream_cursor(cursor) == 3);
        assert(atomic_load(&buffer->owners) == 1 && atomic_load(&file->owners) == 1);
        assert(lease[6] == 55 && !memcmp(lease + 7, "xyz", 3) && lease[10] == 55);
        csxx_stream_close(file);
        csxx_stream_close(file);
        assert(!csxx_pending);
    }
    drain();
    for (int i = 0; i < 64; ++i) assert(replacement->data[i] == 91);
    csxx_gc_collect(NULL);
    assert(!atomic_load(&live_jobs) && !atomic_load(&live_cancel_states));
    if (!stress) {
        Array *again = csxx_pool_rent(64);
        assert((uintptr_t)again == original);
        for (int i = 0; i < 64; ++i) assert(!again->data[i]);
        csxx_gc_collect(NULL);
    }
    assert(!byte_pool.retained);
}

// The file thread is already inside fread. Cancel jobs at both ends and
// in the middle, including an abandoned read and a whole-file operation.
static void cancel_queued(void) {
    enum { BLOCKED, HEAD, KEEP_READ, MIDDLE, DROPPED, KEEP_WRITE, TAIL, COUNT };
    Frame *frame = calloc(1, sizeof(Frame) + (4 * COUNT + 4) * sizeof(void *));
    assert(frame);
    CancelToken *first = frame->roots[frame->count++] = csxx_cancel_new(1);
    CancelToken *second = frame->roots[frame->count++] = csxx_cancel_new(1);
    CancelToken *other = frame->roots[frame->count++] = csxx_cancel_new(1);
    CancelToken *tokens[] = {NULL, first, other, first, second, NULL, first};
    StreamHandle *files[COUNT];
    Array *buffers[COUNT], *cursors[COUNT];
    Task *jobs[COUNT], *whole = NULL;
    atomic_store(&reading, 0);
    atomic_store(&proceed, 0);
    for (int i = 0; i < COUNT; ++i) {
        if (i == TAIL) {
            Text *path = csxx_string("unused", 6);
            whole = frame->roots[frame->count++] = csxx_file_async(0, path, NULL, second, CANCELED);
            assert(whole);
        }
        files[i] = frame->roots[frame->count++] = sample();
        cursors[i] = frame->roots[frame->count++] = csxx_array(3, 8, NULL);
        buffers[i] = frame->roots[frame->count++] = csxx_pool_rent(32);
        memset(buffers[i]->data, '0' + i, 32);
        int op = i == MIDDLE || i == KEEP_WRITE ? STREAM_WRITE : STREAM_READ;
        jobs[i] = csxx_stream_transfer(op, files[i], cursors[i], buffers[i],
                                       NULL, NULL, NULL, 5, 3, tokens[i], CANCELED);
        assert(jobs[i]);
        if (i != DROPPED) frame->roots[frame->count++] = jobs[i];
        csxx_pool_return(buffers[i], 0);
        if (i == BLOCKED) while (!atomic_load(&reading)) csxx_sleep(1);
    }
    csxx_gc_collect(frame);
    free(frame);
    csxx_cancel(first);
    csxx_cancel(first);
    lock_pool();
    assert(file_pool.head == jobs[KEEP_READ]->job && file_pool.tail == whole->job);
    assert(!first->state->files && file_pool.outstanding == 5);
    unlock_pool();
    csxx_cancel(second);
    csxx_cancel(second);
    lock_pool();
    assert(file_pool.head == jobs[KEEP_READ]->job && file_pool.tail == jobs[KEEP_WRITE]->job);
    assert(!second->state->files && file_pool.outstanding == 3);
    unlock_pool();

    // Include abandoned cleanup in the deadline. No file worker can help.
    int64_t deadline = task_now() + 5000;
    for (;;) {
        lock_pool();
        int finished = pool.outstanding == 3;
        unlock_pool();
        if (finished) break;
        assert(task_now() < deadline);
        csxx_sleep(1);
    }
    assert(csxx_task_ready(whole));
    csxx_task_wait(whole);
    expect(CANCELED);
    for (int i = 0; i < COUNT; ++i) {
        if (tokens[i] != first && tokens[i] != second) {
            assert(!csxx_task_ready(jobs[i]) && csxx_stream_busy(cursors[i]));
            continue;
        }
        if (i != DROPPED) {
            assert(csxx_task_ready(jobs[i]));
            csxx_task_wait(jobs[i]);
            expect(CANCELED);
        }
        assert(!csxx_stream_busy(cursors[i]) && !*stream_cursor(cursors[i]));
        assert(atomic_load(&files[i]->owners) == 1 && atomic_load(&buffers[i]->owners) == 1);
        assert(buffers[i]->data[5] == '0' + i);
    }
    // Reuse the abandoned cursor to check that the repaired tail accepts work.
    Task *flush = csxx_stream_transfer(STREAM_FLUSH, files[DROPPED], cursors[DROPPED],
                                       NULL, NULL, NULL, NULL, 0, 0, NULL, CANCELED);
    assert(flush && csxx_stream_busy(cursors[DROPPED]));
    atomic_store(&proceed, 1);
    assert(csxx_task_wait(jobs[BLOCKED]) == 3);
    assert(csxx_task_wait(jobs[KEEP_READ]) == 3);
    assert(csxx_task_wait(jobs[KEEP_WRITE]) == 3);
    csxx_task_wait(flush);
    assert(!csxx_pending && !memcmp(buffers[KEEP_READ]->data + 5, "xyz", 3));
    rewind(files[KEEP_WRITE]->file);
    assert(fgetc(files[KEEP_WRITE]->file) == '0' + KEEP_WRITE);
    assert(fgetc(files[MIDDLE]->file) == 'x');
    drain();
    csxx_gc_collect(NULL);
    assert(!atomic_load(&live_jobs) && !atomic_load(&live_cancel_states));
}

static uint64_t race_return(const uint64_t *args) {
    Array *proxy = (Array *)(uintptr_t)args[0];
    csxx_pool_return(proxy, 0);
    if (!csxx_pending) return 1;
    expect(tags[FAULT_DISPOSED]);
    return 0;
}

static void concurrent_return(void) {
    Array *owner = csxx_pool_rent(1024);
    uint64_t arg = (uintptr_t)owner;
    Task *tasks[16];
    for (int i = 0; i < 16; ++i)
        tasks[i] = start_job(race_return, 1, &arg, 0, 0, 1, 0, 0);
    int winners = 0;
    for (int i = 0; i < 16; ++i) winners += (int)csxx_task_wait(tasks[i]);
    assert(!csxx_pending && winners == 1);
    csxx_pool_check(owner);
    expect(tags[FAULT_DISPOSED]);
    drain();
    csxx_gc_collect(NULL);
}

static void check_limits(void) {
    for (int i = 0; i < 32; ++i) csxx_pool_return(csxx_pool_rent(512), 0);
    for (int i = 0; i < 8; ++i) csxx_pool_return(csxx_pool_rent(POOL_MAX), 0);
    csxx_gc_collect(NULL);
    assert(byte_pool.retained <= POOL_LIMIT);
    assert(byte_pool.counts[pool_bucket(512)] == (stress ? 0 : POOL_PER_BUCKET));
    if (stress) assert(!byte_pool.retained);
    else assert(byte_pool.retained > 2 * POOL_MAX);
}

static void shutdown_complete(void) {
    assert(atomic_load(&last_proxy) && !byte_pool.retained && !atomic_load(&live_jobs));
}

// Start one last read and leave it unobserved. Only main-heap teardown
// releases the first owner, so the worker must finish during shutdown.
static void pending_at_exit(void) {
    atomic_store(&reading, 0);
    shutdown_buffer = csxx_pool_rent(4096);
    Array *cursor = csxx_array(3, 8, NULL);
    assert(csxx_stream_transfer(STREAM_READ, sample(), cursor, shutdown_buffer,
                                NULL, NULL, NULL, 0, 3, NULL, CANCELED));
    while (!atomic_load(&reading)) csxx_sleep(1);
    csxx_pool_return(shutdown_buffer, 1);
    assert(!csxx_pending && atomic_load(&shutdown_buffer->owners) == 2);
}

int main(void) {
#ifdef _WIN32
    assert(!_putenv_s("CSXX_FILE_WORKERS", "1"));
#else
    assert(!setenv("CSXX_FILE_WORKERS", "1", 1));
#endif
    assert(!atexit(shutdown_complete));
    for (int i = 0; i < FAULT_COUNT; ++i) tags[i] = 200 + i;
    csxx_enable_faults(tags, FAULT_COUNT);
    Frame *frame = calloc(1, sizeof(Frame) + 4 * sizeof(void *));
    assert(frame);
    checked_buffers(frame);
    check_sync();
    int calls = sync_calls;
    for (int i = 0; i < 24; ++i) paused_transfer(frame, i % 2, (i / 2) % 2);
    free(frame);
    cancel_queued();
    assert(sync_calls == calls);
    for (int i = 0; i < 32; ++i) concurrent_return();
    check_limits();
    pending_at_exit();
    return 0;
}
