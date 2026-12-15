// Exercise the generated-code ABI, including cases that need control over
// exactly which roots are live at each safepoint. Run tools/verify_tasks.py.
#define CSXX_TASKS 1
#include "../../runtime/csxx.c"
#include "../../runtime/tasks.c"
#include <assert.h>

enum { WORKERS = 8 };
static atomic_int started, proceed;
static const char sample[] = "ab\0\xf0\x9f\x99\x82";

static Frame *roots(size_t count) {
    Frame *frame = calloc(1, sizeof(Frame) + count * sizeof(void *));
    assert(frame);
    frame->count = count;
    return frame;
}

static uint64_t child(const uint64_t *args) {
    csxx_sleep(1);
    return args[0];
}

typedef struct {
    Text *message;
    Array *cycle;
    Task *child;
} Result;

static uint64_t worker(const uint64_t *args) {
    assert(!csxx_pending);
    atomic_fetch_add(&started, 1);
    while (!atomic_load(&proceed)) csxx_sleep(1);
    assert(!args[2]);
    static const int64_t layout[] = {
        3, offsetof(Result, message), offsetof(Result, cycle), offsetof(Result, child)
    };
    Instance *object = csxx_object(sizeof(Result), layout, 1);
    Result *result = (Result *)object->data;
    result->message = (Text *)(uintptr_t)args[0];
    static const int64_t reference[] = {1, 0};
    result->cycle = csxx_array(1, sizeof(void *), reference);
    *(void **)csxx_at(result->cycle, 0, sizeof(void *)) = object;
    result->child = csxx_task_start(child, 1, args + 1, 0, 0);
    Frame *frame = roots(1);
    frame->roots[0] = object;
    for (int i = 0; i < 100; ++i) {
        csxx_array(1024, sizeof(int), NULL);
        csxx_gc_collect(frame);
    }
    free(frame);
    if (args[1] & 1) {
        csxx_pending = object;
        return UINT64_MAX; // A throwing worker has no valid result.
    }
    return (uint64_t)(uintptr_t)object;
}

static void round_trip(void) {
    atomic_store(&started, 0);
    atomic_store(&proceed, 0);
    Frame *frame = roots(WORKERS);
    for (int i = 0; i < WORKERS; ++i) {
        Text *text = csxx_string(sample, sizeof sample - 1);
        uint64_t args[] = {(uint64_t)(uintptr_t)text, (uint64_t)i, 0};
        frame->roots[i] = csxx_task_start(worker, 3, args, 5, 1);
        // Destroy both caller-side inputs before the workers read their copies.
        memset(args, 0, sizeof args);
        csxx_gc_collect(frame);
        assert(!csxx_task_ready(frame->roots[i]));
    }
    while (atomic_load(&started) != WORKERS) csxx_sleep(1);
    // Drop two unjoined tasks, including a failed one and their child handles.
    frame->count -= 2;
    atomic_store(&proceed, 1);
    // Reap a retained failed worker. Its exception stays dormant until wait.
    Task *failed = frame->roots[1];
    while (!csxx_task_ready(failed)) csxx_sleep(1);
    csxx_gc_collect(frame);
    assert(!failed->job && failed->error && !csxx_pending);
    for (size_t i = 0; i < frame->count; ++i) {
        Task *task = frame->roots[i];
        Instance *first = NULL;
        for (int pass = 0; pass < 2; ++pass) {
            assert(!csxx_pending);
            Instance *object = (Instance *)(uintptr_t)csxx_task_wait(task);
            assert(csxx_task_ready(task));
            if (i & 1) {
                assert(!object && csxx_pending);
                object = csxx_pending;
                csxx_pending = NULL;
            } else assert(object && !csxx_pending);
            if (!pass) first = object;
            assert(object == first);
            csxx_gc_collect(frame); // Only the task cache roots this graph.
            Result *result = (Result *)object->data;
            assert(*(void **)csxx_at(result->cycle, 0, sizeof(void *)) == object);
            assert(csxx_task_wait(result->child) == i);
            assert(result->message->units == 5 && result->message->bytes == 7);
            assert(!memcmp(result->message->data, sample, sizeof sample));
        }
    }
    free(frame);
    csxx_gc_collect(NULL);
    assert(!heap && !bytes && !atomic_load(&active_workers));
}

static uint64_t on_exit_worker(const uint64_t *args) {
    csxx_sleep((int32_t)args[0]);
    csxx_print(csxx_string("finished", 8), 1, 0);
    return 0;
}

int main(int argc, char **argv) {
    uint64_t ms = 1;
    if (argc == 2 && !strcmp(argv[1], "fatal")) {
        ms = UINT64_MAX;
        csxx_task_start(on_exit_worker, 1, &ms, 0, 0);
        return 0;
    }
    for (int i = 0; i < 10; ++i) round_trip();
    for (int i = 0; i < WORKERS; ++i) csxx_task_start(on_exit_worker, 1, &ms, 0, 0);
    return 0; // The process exit handler must join every remaining worker.
}
