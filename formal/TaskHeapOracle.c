// Exercise the real worker pool, coroutine ABI and collector. The delayed
// continuation is released by cancellation after the owner has collected.
#define CSXX_TASKS 1
#define CSXX_TEST_TASKS 1
#include "../runtime/csxx.c"
#include "../runtime/tasks.c"
#include "../runtime/groups.c"

typedef struct {
    Instance *nodes[3];
    unsigned mode;
    size_t heap_bytes;
} Paused;

static unsigned bit(Object *o) {
    if (!o) return 0;
    if (o->kind != GC_INSTANCE || ((Instance *)o)->class_tag > 2) FAIL("invalid node");
    return 1u << ((Instance *)o)->class_tag;
}

// Project away the scheduling token and the task handle itself.
static unsigned mask(Object *list, size_t total) {
    unsigned found = 0;
    for (Object *o = list; o; o = o->next) {
        if (o->size > total || o->marked) FAIL("invalid heap accounting or mark");
        total -= o->size;
        if (o->kind == GC_TASK || o->kind == GC_TOKEN) continue;
        unsigned flag = bit(o);
        if (found & flag) FAIL("duplicate heap node");
        found |= flag;
    }
    if (total) FAIL("heap list does not match byte accounting");
    return found;
}

static void resumed(void *data) {
    Paused *frame = data;
    if (frame->heap_bytes != bytes || mask(heap, bytes) != 7) FAIL("lost suspended graph");
    // A failing job returns a deliberately non-null reference. run_task
    // must suppress it before tracing only the pending exception.
    if (frame->mode == 1) csxx_pending = frame->nodes[1];
    uint64_t result = frame->mode == 2 ? 42 : (uintptr_t)frame->nodes[0];
    csxx_coro_result(frame, result);
}

static uint64_t child(const uint64_t *args) {
    static const int64_t layout[] = {3, 0, sizeof(void *), 2 * sizeof(void *)};
    Paused *frame = csxx_frame_allocate(sizeof(*frame));
    for (unsigned i = 0; i < 3; i++) frame->nodes[i] = csxx_object(3 * sizeof(void *), layout, i);
    for (unsigned i = 0; i < 3; i++)
        for (unsigned j = 0; j < 3; j++)
            if (args[1] & (1u << (3 * i + j)))
                memcpy(frame->nodes[i]->data + j * sizeof(void *), &frame->nodes[j], sizeof(void *));
    frame->mode = (unsigned)args[2];
    frame->heap_bytes = bytes;
    if (!csxx_park(frame, resumed, (void *)(uintptr_t)args[0], 60000, 1))
        FAIL("expected a real suspended continuation");
    return 0;
}

static void snapshot(Task *task, unsigned child_mask, Object *root, char end) {
    unsigned cache = 0;
    if (task && !task->job) {
        if (task->error && task->result) FAIL("failure cached a result");
        if (task->error) cache = bit(task->error);
        else if (task->result_ref) cache = bit((Object *)(uintptr_t)task->result);
    }
    if (root && csxx_pending) FAIL("unexpected exception");
    printf("%u/%u/%u/%u/%u/%zu%c", child_mask, mask(heap, bytes), (unsigned)(task != NULL),
           cache, bit(root ? root : csxx_pending), atomic_load(&live_jobs), end);
}

static Object *observe(Task *task, unsigned mode) {
    csxx_pending = NULL;
    uint64_t value = csxx_task_wait(task);
    if (mode == 1) {
        if (value || !csxx_pending) FAIL("wait lost the exception");
    } else {
        if (csxx_pending || (mode == 2 && value != 42)) FAIL("invalid wait result");
        if (mode == 0) return (Object *)(uintptr_t)value;
    }
    return NULL;
}

// Bound each wait even if a regression loses a notification. The worker
// parks on a much longer timer. Only cancellation should wake it here.
static void wait_progress(int64_t start) {
    int64_t elapsed = task_now() - start;
    if (elapsed < 0 || elapsed >= 10000) FAIL("task handoff timed out");
    // Dispatch only signals space when a waiter is registered. Subscribe
    // under the same lock as reserve_job, including on spurious wakeups.
    ++pool.submitters;
    wait_ns(&space, (10000 - elapsed) * 1000000);
    --pool.submitters;
}

static void scenario(Frame *roots, unsigned edges, unsigned mode, unsigned path) {
    CancelToken *token = csxx_cancel_new(9);
    uint64_t args[] = {(uintptr_t)token, edges, mode};
    Task *task = csxx_task_start_tokens(child, 3, args, 0, 1, mode != 2);
    if (!task) FAIL("unexpected task rejection");
    // dispatch wakes space after parking. Only inspect the packet with
    // pool_lock held, while it is registered in this token's timer list.
    lock_pool();
    int64_t start = task_now();
    while (!token->state->timers) wait_progress(start);
    unlock_pool();
    roots->roots[0] = token;
    if (path == 0) task = NULL;
    roots->roots[1] = task;
    csxx_gc_collect(roots);
    lock_pool();
    Job *parked = token->state->timers;
    if (!parked || (!!parked->abandoned != (path == 0))) FAIL("bad parked ownership");
    unsigned parked_mask = mask(parked->objects, parked->bytes);
    unlock_pool();
    snapshot(task, parked_mask, NULL, ' ');

    csxx_cancel(token);
    lock_pool();
    start = task_now();
    while (pool.outstanding) wait_progress(start);
    unlock_pool();
    if (task && (!task->job || !csxx_task_ready(task))) FAIL("missing task publication");
    snapshot(task, task ? mask(task->job->objects, task->job->bytes) : 0, NULL, ' ');

    Object *root = NULL;
    if (path < 3) {
        if (path < 2) task = NULL;
        roots->roots[1] = task;
        csxx_gc_collect(roots);
        if (csxx_pending) FAIL("collection delivered a pending exception");
    } else root = observe(task, mode);
    snapshot(task, 0, root, ' ');
    if (task) {
        Object *again = observe(task, mode);
        if (root && again != root) FAIL("repeated wait changed result identity");
        root = again;
    } else csxx_gc_collect(roots);
    snapshot(task, 0, root, ' ');

    // Exercise the task cache alone or the caller's result/exception alone.
    if (path == 4) {
        root = NULL;
        csxx_pending = NULL;
    } else task = NULL;
    roots->roots[0] = root;
    roots->roots[1] = task;
    csxx_gc_collect(roots);
    snapshot(task, 0, root, ' ');
    csxx_pending = NULL;
    csxx_gc_collect(NULL);
    snapshot(NULL, 0, NULL, '\n');
    if (heap || bytes || pending || atomic_load(&live_jobs) || atomic_load(&live_cancel_states))
        FAIL("handoff left live state");
}

int main(void) {
    Frame *roots = calloc(1, sizeof(Frame) + 2 * sizeof(void *));
    if (!roots) return 1;
    roots->count = 2;
    unsigned edges, mode, path;
    while (scanf(" task %u %u %u", &edges, &mode, &path) == 3) {
        if (edges >= 512 || mode >= 3 || path >= 5) return 2;
        scenario(roots, edges, mode, path);
    }
    free(roots);
    return feof(stdin) ? 0 : 3;
}
