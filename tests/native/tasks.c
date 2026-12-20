// Exercise the generated-code ABI, including cases that need control over
// exactly which roots are live at each safepoint. Run tools/verify_tasks.py.
#define CSXX_TASKS 1
#define CSXX_TEST_TASKS 1
#include "../../runtime/csxx.c"
#include "../../runtime/tasks.c"
#include "../../runtime/groups.c"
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

// Discarding the last handle no longer waits in the collector. Observe
// completion of all outstanding disposal work before checking heap totals.
static void drain(void) {
    lock_pool();
    while (pool.outstanding || pool.starting) wait_for(&space);
    unlock_pool();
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
    drain();
    assert(!heap && !bytes && !atomic_load(&active_workers));
}

// A child is held open by the token until its parent has exited, the entire
// graph has changed owners and the creator's original token has been swept.
typedef struct {
    Text *message;
    Task *child;
    CancelToken *token;
} Envelope;

static Instance *envelope(Text *text, Task *child_task, CancelToken *token) {
    static const int64_t layout[] = {
        3, offsetof(Envelope, message), offsetof(Envelope, child), offsetof(Envelope, token)
    };
    Instance *instance = csxx_object(sizeof(Envelope), layout, 2);
    Envelope *result = (Envelope *)instance->data;
    result->message = text;
    result->child = child_task;
    result->token = token;
    return instance;
}

static uint64_t cancellable(const uint64_t *args) {
    CancelToken *token = (CancelToken *)(uintptr_t)args[0];
    Text *text = (Text *)(uintptr_t)args[1];
    Frame *frame = roots(2);
    frame->roots[0] = token;
    frame->roots[1] = text;
    // Exceed the normal collection threshold even with stress mode disabled.
    for (int i = 0; i < 128; ++i) {
        csxx_array(4096, sizeof(int), NULL);
        if (csxx_gc_due) csxx_gc_collect(frame);
    }
    assert(collections > 0 && !csxx_cancelled(token));
    atomic_fetch_add(&started, 1);
    while (!csxx_cancelled(token)) csxx_sleep(1);
    csxx_gc_collect(frame);
    free(frame);
    assert(!memcmp(text->data, sample, sizeof sample));
    // Cancellation is cooperative. Some workers return normally and others
    // choose to throw an exception retaining their own managed token wrapper.
    if (args[2] & 1) {
        csxx_pending = envelope(text, NULL, token);
        return UINT64_MAX;
    }
    return (uint64_t)(uintptr_t)token;
}

static uint64_t parent(const uint64_t *args) {
    int text_index = args[0] & 1 ? 62 : 63;
    int token_index = args[0] & 1 ? 63 : 62;
    assert(args[token_index] == args[1] && !args[2]);
    CancelToken *token = (CancelToken *)(uintptr_t)args[token_index];
    assert(!token->layout && token->class_tag == 17 && csxx_hash(token, 0) == args[3]);
    uint64_t packet[] = {args[1], args[text_index], args[0]};
    Task *task = csxx_task_start_tokens(cancellable, 3, packet, 2, 1, 1);
    Instance *result = envelope((Text *)(uintptr_t)args[text_index], task, token);
    if (args[0] & 1) {
        csxx_pending = result;
        return UINT64_MAX;
    }
    return (uint64_t)(uintptr_t)result;
}

static void assert_empty(void) {
    drain();
    assert(!heap && !bytes && !atomic_load(&active_workers));
    assert(!atomic_load(&live_jobs) && !atomic_load(&live_cancel_states));
    assert(!atomic_load(&live_cells));
}

// Keep a proxy, collect the original header's heap and then launch again
// from the proxy. Neither a collector nor the reuse cache may touch the
// retained scalar bytes. A returned proxy can become the last owner.
static uint64_t shared_leaf(const uint64_t *args) {
    void *array = (void *)(uintptr_t)args[0];
    void *cell = (void *)(uintptr_t)args[1];
    void *text = (void *)(uintptr_t)args[2];
    Frame *frame = roots(3);
    frame->roots[0] = array;
    frame->roots[1] = cell;
    frame->roots[2] = text;
    while (!atomic_load(&proceed)) csxx_sleep(1);
    csxx_gc_collect(frame);
    Text *message = csxx_shared_read_text(text);
    assert(message->bytes == sizeof sample - 1 && !memcmp(message->data, sample, sizeof sample));
    csxx_shared_write_text(text, message);
    atomic_fetch_add((_Atomic int *)csxx_shared_slot(cell), 1);
    atomic_fetch_add((_Atomic int *)csxx_at(array, 1, sizeof(int)), 1);
    free(frame);
    return args[0];
}

static uint64_t shared_parent(const uint64_t *args) {
    Task *task = csxx_task_start_shared(shared_leaf, 3, args, 0, 0, 7, 1);
    Frame *frame = roots(1);
    frame->roots[0] = task;
    csxx_gc_collect(frame);
    free(frame);
    return csxx_task_wait(task);
}

static void shared_round_trip(void) {
    atomic_store(&proceed, 0);
    Array *array = csxx_array(3, sizeof(int), NULL);
    SharedCell *cell = csxx_shared_new(21);
    SharedCell *text = csxx_shared_new(22);
    csxx_shared_write_text(text, csxx_string(sample, sizeof sample - 1));
    uint64_t args[] = {(uintptr_t)array, (uintptr_t)cell, (uintptr_t)text};
    Frame *frame = roots(WORKERS);
    for (int i = 0; i < WORKERS; ++i) {
        frame->roots[i] = csxx_task_start_shared(shared_parent, 3, args, 0, 0, 7, 1);
    }
    csxx_gc_collect(frame);
    assert(atomic_load(&live_cells) == 2);
    for (int i = 0; i < 32; ++i) {
        csxx_array(3, sizeof(int), NULL);
        csxx_gc_collect(frame);
    }
    atomic_store(&proceed, 1);
    Array *previous = NULL;
    for (int i = 0; i < WORKERS; ++i) {
        Array *result = (Array *)(uintptr_t)csxx_task_wait(frame->roots[i]);
        assert(!csxx_pending && result && (!previous || csxx_array_equal(previous, result)));
        previous = result;
        csxx_gc_collect(frame);
    }
    assert(*(int *)csxx_at(previous, 1, sizeof(int)) == WORKERS);
    free(frame);
    csxx_gc_collect(NULL);
    assert_empty();
}

#ifdef CSXX_DARWIN_WAITERS
// Force a timeout immediately before a concurrent signal would acquire
// pool_lock. The next unrelated wait must not consume that signal.
static void waiter_reuse(void) {
    TaskCondition first, second;
    init_condition(&first);
    init_condition(&second);
    lock_pool();
    Waiter *a = link_waiter(&first);
    Waiter *b = link_waiter(&first);
    Waiter *c = link_waiter(&first);
    Waiter *d = link_waiter(&first);
    assert(dispatch_semaphore_wait(b->gate, DISPATCH_TIME_NOW));
    recycle_waiter(&first, b, 1);
    assert(a->next == c && c->previous == a);
    assert(dispatch_semaphore_wait(a->gate, DISPATCH_TIME_NOW));
    wake_one(&first);
    assert(!a->linked && first.head == c && first.tail == d);
    recycle_waiter(&first, a, 1);
    Waiter *fresh = link_waiter(&second);
    assert(fresh == a);
    wake_all(&first);
    assert(!first.head && !first.tail);
    assert(dispatch_semaphore_wait(fresh->gate, DISPATCH_TIME_NOW));
    recycle_waiter(&second, fresh, 1);
    assert(!dispatch_semaphore_wait(c->gate, DISPATCH_TIME_NOW));
    assert(!dispatch_semaphore_wait(d->gate, DISPATCH_TIME_NOW));
    recycle_waiter(&first, c, 0);
    recycle_waiter(&first, d, 0);
    drop_condition(&first);
    drop_condition(&second);
    unlock_pool();
}
#endif

static uint64_t serial_job(const uint64_t *args) {
    static _Thread_local uint64_t generation;
    assert(generation++ == args[0]);
    assert(!heap && !pending && !csxx_pending && !bytes && !peak && !reclaimed && !collections);
    assert(threshold == task_array_budget(min_interval, task_array_limit, pause_target_ns));
    assert(gc_budget == threshold && csxx_gc_due == stress);
    csxx_array(128, sizeof(int), NULL);
    if (args[0] & 1) csxx_pending = csxx_object(8, NULL, 1);
    return args[0];
}

static void serial_reuse(void) {
    uint64_t value = 0;
    deny_worker_start = 1;
    assert(!csxx_task_start(child, 1, &value, 0, 0));
    assert(!pool.count && !pool.outstanding && !heap && !bytes);
    deny_worker_start = 0;
    for (uint64_t i = 0; i < 256; ++i) {
        Task *task = csxx_task_start(serial_job, 1, &i, 0, 0);
        uint64_t value = csxx_task_wait(task);
        if (i & 1) {
            assert(!value && csxx_pending);
            csxx_pending = NULL;
        } else assert(value == i && !csxx_pending);
        csxx_gc_collect(NULL);
        assert_empty();
    }
    assert(pool.count == 1);
}

static atomic_int allow_release;

static uint64_t blocked_job(const uint64_t *args) {
    atomic_fetch_add(&started, 1);
    if (!args[0]) {
        // Only the next submission into a full queue can release the barrier.
        while (!atomic_load(&allow_release) || !atomic_load(&blocked_submissions)) csxx_sleep(1);
        atomic_store(&proceed, 1);
    }
    while (!atomic_load(&proceed)) csxx_sleep(1);
    assert(!csxx_pending);
    return args[0] + 1;
}

static void saturation(void) {
    atomic_store(&started, 0);
    atomic_store(&proceed, 0);
    atomic_store(&allow_release, 0);
    Frame *frame = roots(MAX_WORKERS + MAX_BACKLOG + 1);
    for (uint64_t i = 0; i < frame->count; ++i) {
        if (i == MAX_WORKERS) {
            while (atomic_load(&started) != MAX_WORKERS) csxx_sleep(1);
            assert(atomic_load(&active_workers) == MAX_WORKERS);
        }
        if (i == MAX_WORKERS + MAX_BACKLOG) {
            lock_pool();
            int timeout = pool.queue_timeout_ms;
            pool.queue_timeout_ms = 3;
            unlock_pool();
            int64_t now = task_now();
            assert(!csxx_task_start(blocked_job, 1, &i, 0, 0));
            assert(task_now() - now >= 3 && atomic_load(&blocked_submissions));
            lock_pool();
            assert(pool.outstanding == MAX_WORKERS + MAX_BACKLOG);
            pool.queue_timeout_ms = timeout;
            unlock_pool();
            atomic_store(&blocked_submissions, 0);
            atomic_store(&allow_release, 1);
        }
        frame->roots[i] = csxx_task_start(blocked_job, 1, &i, 0, 0);
    }
    assert(atomic_load(&blocked_submissions) > 0);
    for (size_t i = frame->count; i > 0; --i) {
        assert(csxx_task_wait(frame->roots[i - 1]) == i);
        csxx_gc_collect(frame);
    }
    assert(pool.count == MAX_WORKERS);
    free(frame);
    csxx_gc_collect(NULL);
    assert_empty();
}

// Drive the same ABI as LLVM's split functions with C callbacks so the
// scheduler, frame transitions and private heap transfers run under TSan.
typedef struct {
    Task *task;
    Text *text;
    uint64_t index;
    size_t bytes;
} Suspended;

static atomic_int resumed, timers;

static void timer_resume(void *frame) {
    atomic_fetch_add(&timers, 1);
    csxx_coro_result(frame, *(uint64_t *)frame);
}

static uint64_t timer(const uint64_t *args) {
    uint64_t *frame = csxx_frame_allocate(sizeof(*frame));
    *frame = args[0];
    assert(csxx_park(frame, timer_resume, NULL, (int32_t)(1 + args[0] % 7), 1));
    return 0;
}

static void parent_resume(void *frame) {
    Suspended *state = frame;
    assert(!csxx_pending && state->bytes == bytes);
    assert(csxx_task_ready(state->task));
    assert(csxx_task_wait(state->task) == state->index);
    Frame *live = roots(1);
    live->roots[0] = state->text;
    csxx_gc_collect(live);
    free(live);
    assert(state->text->bytes == 7 && !memcmp(state->text->data, sample, 7));
    if (state->index & 1) csxx_pending = csxx_object(8, NULL, 1);
    atomic_fetch_add(&resumed, 1);
    csxx_coro_result(frame, state->index + 1);
}

static uint64_t parent_await(const uint64_t *args) {
    Suspended *state = csxx_frame_allocate(sizeof(*state));
    state->text = csxx_string(sample, sizeof sample - 1);
    state->index = args[0];
    state->task = csxx_task_start(timer, 1, args, 0, 0);
    state->bytes = bytes;
    if (!csxx_park(state, parent_resume, state->task, 0, 0)) parent_resume(state);
    return 0;
}

static uint64_t synchronous_join(const uint64_t *args) {
    return csxx_task_wait(csxx_task_start(parent_await, 1, args, 0, 0));
}

static void failed_expansion(void) {
    // The sole worker must be able to finish accepted work, including a
    // nested synchronous wait, even if no new thread can be started.
    lock_pool();
    deny_worker_start = 1;
    unlock_pool();
    uint64_t value = 42;
    assert(csxx_task_wait(csxx_task_start(synchronous_join, 1, &value, 0, 0)) == value + 1);
    csxx_gc_collect(NULL);
    assert_empty();
    lock_pool();
    assert(pool.count == 1);
    deny_worker_start = 0;
    unlock_pool();
}

static uint64_t completed_transport(const uint64_t *args) {
    assert((uintptr_t)running_job->external_result == args[0] + 1);
    return args[0];
}

// Two workers compete for the last expansion slot. Neither parent helps
// the pool until both submissions have returned and one child is running.
static atomic_int producers, submitted, children, release_batch;

static uint64_t gated_child(const uint64_t *args) {
    assert(gc_budget == task_array_budget(min_interval, task_array_limit, pause_target_ns));
    atomic_fetch_add(&children, 1);
    while (!atomic_load(&release_batch)) csxx_sleep(1);
    return args[0] + 1;
}

static uint64_t submit_child(const uint64_t *args) {
    gc_budget = min_interval / 2;
    atomic_fetch_add(&producers, 1);
    while (atomic_load(&producers) < 2) csxx_sleep(1);
    Task *task = csxx_task_start(gated_child, 1, args, 0, 0);
    assert(task);
    atomic_fetch_add(&submitted, 1);
    while (!atomic_load(&release_batch)) csxx_sleep(1);
    uint64_t result = csxx_task_wait(task);
    assert(gc_budget == min_interval / 2 && !csxx_pending);
    return result;
}

static void concurrent_expansion(void) {
    lock_pool();
    int saved = pool.limit;
    assert(pool.count == 1 && saved >= 3 && !pool.outstanding);
    pool.limit = 3;
    unlock_pool();

    uint64_t x = 20, y = 40, z = 60;
    Task *a = csxx_task_start(submit_child, 1, &x, 0, 0);
    Task *b = csxx_task_start(submit_child, 1, &y, 0, 0);
    assert(a && b);
    while (atomic_load(&submitted) < 2 || !atomic_load(&children)) csxx_sleep(1);

    // Publishing a transport uses the lock-held expansion path. Neither
    // publisher may exceed the shared limit or discard an admitted job.
    Task *io = start_job(completed_transport, 1, &z, 0, 0, 0, 0, 1);
    assert(io);
    lock_pool();
    assert(pool.count == 3 && !pool.starting && active_workers == 3);
    assert(pool.outstanding == 5 && pool.queued == 1 && atomic_load(&children) == 1);
    io->job->external_result = (void *)(uintptr_t)(z + 1);
    ready_job(io->job);
    assert(pool.count == 3 && !pool.starting && pool.queued == 2);
    unlock_pool();

    atomic_store(&release_batch, 1);
    assert(csxx_task_wait(a) == x + 1 && csxx_task_wait(b) == y + 1);
    assert(csxx_task_wait(io) == z && atomic_load(&children) == 2);
    csxx_gc_collect(NULL);
    assert_empty();
    lock_pool();
    assert(pool.count == 3 && !pool.starting && !pool.queued && !pool.helpers);
    pool.limit = saved;
    unlock_pool();
}

static void reject_at_capacity(void) {
    lock_pool();
    int saved = pool.max_jobs;
    pool.max_jobs = 1;
    unlock_pool();

    // Hold an unpublished transport. Rejection must precede both GC handle
    // allocation and the first retain of any argument's native storage.
    uint64_t value = 7;
    Task *transport = start_job(completed_transport, 1, &value, 0, 0, 0, 0, 1);
    Job *pending_job = transport->job;
    SharedCell *cell = csxx_shared_new(3);
    CancelToken *token = csxx_cancel_new(5);
    Array *array = csxx_array(4, sizeof(int), NULL);
    uint64_t args[] = {(uintptr_t)csxx_string(sample, sizeof sample - 1),
                       (uintptr_t)token, (uintptr_t)cell, (uintptr_t)array};
    size_t before = bytes;
    for (int i = 0; i < 1024; ++i) {
        assert(!start_job(child, 4, args, 1, 2, 12, 0, i & 1));
    }
    assert(bytes == before && atomic_load(&live_jobs) == 1);
    assert(atomic_load(&cell->state->owners) == 1);
    assert(atomic_load(&token->state->references) == 1);
    assert(atomic_load(&array->owners) == 1);
    csxx_gc_collect(NULL);
    // Dropping the last handle cannot release capacity until the detached
    // transfer actually finishes and its independent heap has been disposed.
    assert(!csxx_task_start(child, 1, &value, 0, 0));
    lock_pool();
    assert(pool.outstanding == 1 && pending_job->abandoned);
    pending_job->external_result = (void *)(uintptr_t)(value + 1);
    ready_job(pending_job);
    unlock_pool();
    assert_empty();
    assert(csxx_task_wait(csxx_task_start(child, 1, &value, 0, 0)) == value);
    csxx_gc_collect(NULL);
    assert_empty();
    lock_pool();
    pool.max_jobs = saved;
    unlock_pool();
}

static void transport_progress(void) {
    // Keep requests pending without occupying any worker. Drop half of the
    // handles, collect, then publish out-of-order completions as the HTTP
    // reactor would. The scheduler must dispose of the abandoned graphs.
    enum { REQUESTS = 512 };
    Frame *frame = roots(REQUESTS);
    Job *pending_jobs[REQUESTS];
    for (uint64_t i = 0; i < frame->count; ++i) {
        Task *task = start_job(completed_transport, 1, &i, 0, 0, 0, 0, 1);
        frame->roots[i] = task;
        pending_jobs[i] = task->job;
    }
    frame->count = REQUESTS / 2;
    csxx_gc_collect(frame);
    uint64_t arg = 42;
    assert(csxx_task_wait(csxx_task_start(timer, 1, &arg, 0, 0)) == arg);
    for (size_t i = REQUESTS; i > 0; --i) {
        lock_pool();
        Job *job = pending_jobs[i - 1];
        job->external_result = (void *)(uintptr_t)i;
        ready_job(job);
        unlock_pool();
    }
    for (size_t i = 0; i < frame->count; ++i)
        assert(csxx_task_wait(frame->roots[i]) == i);
    free(frame);
    csxx_gc_collect(NULL);
    assert_empty();
}

typedef struct {
    CancelToken *token;
    uint64_t index;
} Timed;

static atomic_int timer_returns;

static void timed_resume(void *frame) {
    Timed *state = frame;
    Frame *live = roots(1);
    live->roots[0] = state->token;
    csxx_gc_collect(live);
    free(live);
    int canceled = csxx_cancelled(state->token);
    atomic_fetch_add(&timer_returns, 1);
    csxx_coro_result(frame, state->index * 2 + canceled);
}

static uint64_t timed_start(const uint64_t *args) {
    Timed *frame = csxx_frame_allocate(sizeof *frame);
    frame->token = (CancelToken *)(uintptr_t)args[0];
    frame->index = args[1];
    if (!csxx_park(frame, timed_resume, frame->token, (int32_t)args[2], 1))
        timed_resume(frame);
    else if (args[3])
        // Force cancellation between recording the wait and publishing
        // the timer under pool_lock, before this callback returns.
        csxx_cancel(frame->token);
    return 0;
}

static Task *start_delay(CancelToken *token, uint64_t index, int ms, int cancel_before_insert) {
    uint64_t args[] = {(uintptr_t)token, index, (uint64_t)ms, (uint64_t)cancel_before_insert};
    Task *task = csxx_task_start_tokens(timed_start, 4, args, 0, 1, 0);
    assert(task);
    return task;
}

// Inspect both indexes under the lock. Each linked timer must point back to
// the same job in the heap, including jobs whose owner was collected.
static void check_timers(CancelToken *token, int expected) {
    lock_pool();
    int count = 0;
    Job *previous = NULL;
    for (Job *job = token->state->timers; job; job = job->continuation.timer_next) {
        Continuation *timer = &job->continuation;
        assert(++count <= expected && timer->cancel == token->state);
        assert(timer->timer_prev == previous);
        assert(timer->timer_index >= 0 && timer->timer_index < pool.sleeping);
        assert(pool.timers[timer->timer_index] == job);
        previous = job;
    }
    assert(count == expected);
    count = 0;
    for (int i = 0; i < pool.sleeping; ++i) {
        Continuation *timer = &pool.timers[i]->continuation;
        assert(timer->timer_index == i);
        if (i) assert(pool.timers[(i - 1) / 2]->continuation.deadline <= timer->deadline);
        if (timer->cancel == token->state) ++count;
    }
    assert(count == expected);
    unlock_pool();
}

static void cancel_timers(void) {
    enum { DELAYS = 192, LONG_DELAY = 60000 };
    Frame *frame = roots(DELAYS + 2);
    CancelToken *tokens[] = {csxx_cancel_new(17), csxx_cancel_new(17)};
    frame->roots[DELAYS] = tokens[0];
    frame->roots[DELAYS + 1] = tokens[1];
    for (int i = 0; i < DELAYS; ++i) {
        int ms = LONG_DELAY + 100 * ((i * 47) % DELAYS);
        frame->roots[i] = start_delay(tokens[i % 2], i, ms, 0);
    }
    // A deadline guards against stalls. Test progress by observing scheduler
    // state, without requiring any particular native timer resolution.
    int64_t deadline = task_now() + 10000;
    for (;;) {
        lock_pool();
        int sleeping = pool.sleeping;
        unlock_pool();
        if (sleeping == DELAYS) break;
        assert(task_now() < deadline);
        csxx_sleep(1);
    }
    for (int i = 0; i < DELAYS; i += 3) frame->roots[i] = NULL;
    csxx_gc_collect(frame);
    check_timers(tokens[0], DELAYS / 2);
    check_timers(tokens[1], DELAYS / 2);
    csxx_cancel(tokens[0]);
    csxx_cancel(tokens[0]);
    check_timers(tokens[0], 0);
    check_timers(tokens[1], DELAYS / 2);
    for (int i = 0; i < DELAYS; ++i) {
        Task *task = frame->roots[i];
        if (!task) continue;
        if (i % 2) assert(!csxx_task_ready(task));
        else assert(csxx_task_wait(task) == (uint64_t)i * 2 + 1);
    }
    // A short timer must still expire ahead of the unrelated long timers.
    assert(csxx_task_wait(start_delay(tokens[1], 7, 1, 0)) == 14);
    check_timers(tokens[1], DELAYS / 2);
    csxx_cancel(tokens[1]);
    for (int i = 1; i < DELAYS; i += 2) {
        if (frame->roots[i]) assert(csxx_task_wait(frame->roots[i]) == (uint64_t)i * 2 + 1);
    }
    check_timers(tokens[1], 0);
    free(frame);
    csxx_gc_collect(NULL);
    assert_empty();
    assert(atomic_load(&timer_returns) == DELAYS + 1);

    // Race immediate cancellation against insertion and expiry. Either
    // outcome is legal. Every continuation must run exactly once.
    CancelToken *race = csxx_cancel_new(17);
    Task *jobs[DELAYS];
    for (int i = 0; i < DELAYS; ++i) jobs[i] = start_delay(race, i, 1 + i % 3, 0);
    csxx_cancel(race);
    for (int i = 0; i < DELAYS; ++i) assert(csxx_task_wait(jobs[i]) / 2 == (uint64_t)i);
    check_timers(race, 0);
    CancelToken *before = csxx_cancel_new(17);
    assert(csxx_task_wait(start_delay(before, 42, LONG_DELAY, 1)) == 85);
    check_timers(before, 0);
    csxx_gc_collect(NULL);
    assert_empty();
    assert(atomic_load(&timer_returns) == 2 * DELAYS + 2);
}

static void continuations(void) {
    enum { JOBS = 512 };
    Frame *frame = roots(JOBS);
    for (uint64_t i = 0; i < JOBS; ++i) {
        frame->roots[i] = csxx_task_start(parent_await, 1, &i, 0, 0);
        if (!(i % 13)) csxx_gc_collect(frame);
    }
    frame->count = JOBS / 2;
    csxx_gc_collect(frame);
    for (size_t i = 0; i < frame->count; ++i) {
        uint64_t result = csxx_task_wait(frame->roots[i]);
        if (i & 1) {
            assert(!result && csxx_pending);
            csxx_pending = NULL;
        } else assert(result == i + 1 && !csxx_pending);
        csxx_gc_collect(frame);
    }
    free(frame);
    csxx_gc_collect(NULL);
    assert_empty();
    assert(atomic_load(&resumed) == JOBS && atomic_load(&timers) == JOBS);
    uint64_t arg = 41;
    assert(!csxx_task_wait(csxx_task_start(synchronous_join, 1, &arg, 0, 0)));
    assert(csxx_pending);
    csxx_pending = NULL;
    csxx_gc_collect(NULL);
    assert_empty();
    assert(pool.count <= pool.limit && pool.limit == worker_limit());
    assert(!pool.sleeping && !pool.head && !pool.tail && !pool.helpers);
    transport_progress();
    cancel_timers();
    // Exit with a pending continuation. release_heap drops its handle and
    // shutdown must still let it launch and finish its nested timer.
    csxx_task_start(parent_await, 1, &arg, 0, 0);
}

static void cancellation_round_trip(void) {
    atomic_store(&started, 0);
    Frame *frame = roots(WORKERS + 1);
    CancelToken *source = csxx_cancel_new(17);
    frame->roots[WORKERS] = source;
    Envelope *values[WORKERS];
    for (int i = 0; i < WORKERS; ++i) {
        uint64_t args[64] = {(uint64_t)i, (uint64_t)(uintptr_t)source, 0, csxx_hash(source, 0)};
        int text_index = i & 1 ? 62 : 63;
        int token_index = i & 1 ? 63 : 62;
        args[text_index] = (uint64_t)(uintptr_t)csxx_string(sample, sizeof sample - 1);
        args[token_index] = args[1];
        frame->roots[i] = csxx_task_start_tokens(parent, 64, args, UINT64_C(1) << text_index,
                                                  (UINT64_C(1) << token_index) | 6, 1);
        csxx_gc_collect(frame);
    }
    while (atomic_load(&started) != WORKERS) csxx_sleep(1);
    for (int i = 0; i < WORKERS; ++i) {
        Instance *result = (Instance *)(uintptr_t)csxx_task_wait(frame->roots[i]);
        if (i & 1) {
            assert(!result && csxx_pending);
            // Drop the parent handle. Keep only its exception as a root.
            frame->roots[i] = result = csxx_pending;
            csxx_pending = NULL;
        } else assert(result && !csxx_pending);
        values[i] = (Envelope *)result->data;
        assert(values[i]->token != source && !csxx_task_ready(values[i]->child));
    }
    frame->count = WORKERS;
    csxx_gc_collect(frame);
    CancelToken *retained = values[0]->token;
    assert(atomic_load(&retained->state->references) == 2 * WORKERS);
    assert(atomic_load(&active_workers) == WORKERS && !csxx_cancelled(retained));
    csxx_cancel(retained);
    csxx_cancel(retained);
    // Abandon two nested jobs with live token copies and collect their owners.
    frame->count -= 2;
    csxx_gc_collect(frame);
    for (size_t i = 0; i < frame->count; ++i) {
        assert(csxx_cancelled(values[i]->token));
        Task *task = values[i]->child;
        void *first = NULL;
        for (int pass = 0; pass < 2; ++pass) {
            void *result = (void *)(uintptr_t)csxx_task_wait(task);
            if (i & 1) {
                assert(!result && csxx_pending);
                Instance *error = csxx_pending;
                result = error;
                csxx_pending = NULL;
                assert(csxx_cancelled(((Envelope *)error->data)->token));
            } else assert(result && !csxx_pending && csxx_cancelled(result));
            if (!pass) first = result;
            assert(first == result);
            csxx_gc_collect(frame);
        }
    }
    drain();
    assert(atomic_load(&retained->state->references) == 2 * frame->count);
    free(frame);
    csxx_gc_collect(NULL);
    assert_empty();
}

static uint64_t big_graph(const uint64_t *args) {
    (void)args;
    return (uintptr_t)csxx_array(TASK_CHARGE, 1, NULL);
}

static void collection_pressure(void) {
    csxx_gc_collect(NULL);
    uint64_t arg = 42;
    for (int n = 1; n <= 16; ++n) {
        Task *t = csxx_task_start(child, 1, &arg, 0, 0);
        assert(csxx_task_wait(t) == arg);
        assert(csxx_gc_due == (stress || n == 16));
    }
    csxx_gc_collect(NULL);
    assert(!task_pressure && !csxx_gc_due);
    Task *big = csxx_task_start(big_graph, 0, NULL, 0, 1);
    drain();
    assert(atomic_load(&large_result_epoch) != seen_large_result && csxx_task_ready(big));
    Task *next = csxx_task_start(child, 1, &arg, 0, 0);
    assert(csxx_gc_due && csxx_task_wait(next) == arg);
    csxx_gc_collect(NULL); // Reap the unobserved graph.
    assert(atomic_load(&large_result_epoch) == seen_large_result && !task_pressure);
    big = csxx_task_start(big_graph, 0, NULL, 0, 1);
    Array *owned = (Array *)(uintptr_t)csxx_task_wait(big);
    assert(owned->length == TASK_CHARGE);
    csxx_gc_collect(NULL);
    drain();
    assert_empty();
}

static uint64_t on_exit_worker(const uint64_t *args) {
    csxx_sleep((int32_t)args[0]);
    assert(csxx_cancelled((void *)(uintptr_t)args[1]));
    csxx_print(csxx_string("finished", 8), 1, 0);
    return args[1];
}

static void assert_stopped(void) {
    assert_empty();
    assert(!pool.count && !pool.queued && !pool.head && !pool.tail && pool.stopping);
    assert(!pool.sleeping && !pool.outstanding && !pool.timers);
    assert(!pool.starting && !pool.submitters);
#ifdef _WIN32
    assert(!deadline_waiter.thread && !deadline_waiter.stop && !deadline_waiter.clock);
#endif
#ifdef CSXX_DARWIN_WAITERS
    assert(!spare_waiters && !work.head && !work.tail && !space.head && !space.tail);
#endif
}

// Force the two halves of a coroutine to run with another logical heap
// in between. The budget is private to each job, independent of the OS thread.
static void budget_round_trip(void) {
    assert(!running_job && !heap && !threshold);
    Job a = {0}, b = {0};
    a.threshold = a.budget = min_interval;
    b.threshold = b.budget = min_interval;
    restore_heap(&a);
    gc_budget = tune_interval(gc_budget, 101, 100);
    threshold = gc_threshold(700, gc_budget);
    detach_heap(&a);
    assert(!gc_budget && !threshold);
    restore_heap(&b);
    assert(gc_budget == min_interval && threshold == min_interval);
    assert(tune_interval(gc_budget, 500, 0) == min_interval);
    assert(gc_threshold(SIZE_MAX / 2 + 1, gc_budget) == SIZE_MAX);
    detach_heap(&b);
    restore_heap(&a);
    assert(gc_budget == min_interval / 2 && threshold == gc_budget + 700);
    detach_heap(&a);
    for (int count = 1; count <= MAX_WORKERS; ++count) {
        for (int pending = 0; pending <= MAX_WORKERS - count; ++pending) {
            int occupied = count + pending;
            assert(!can_expand(count, pending, MAX_WORKERS, occupied));
            assert(can_expand(count, pending, MAX_WORKERS, occupied + 1)
                   == (occupied < MAX_WORKERS));
        }
    }
}

// Exercise a private worker heap before thread creation. Force deterministic
// sweep order, inspect both byte ledgers and keep aliases across collections.
static void array_cache_rules(void) {
    assert(!running_job && !heap && !threshold);
    const size_t first = sizeof(Array) + 256, second = sizeof(Array) + 304;
    Job owner = {0};
    owner.threshold = owner.budget = min_interval;
    restore_heap(&owner);
    reuse.enabled = 1;
    reuse.array_limit = first + second;
    process_reuse.tracked = 1;
    process_reuse.limit = first + second;
    csxx_array(128, 1, NULL); // Swept after the two larger vectors fill the cache.
    csxx_array(304, 1, NULL);
    Array *packet = csxx_array(256, 1, NULL);
    uint32_t identity = packet->object.identity;
    memset(packet->data, 0xff, 256);
    csxx_gc_collect(NULL);
    assert(reuse.array_retained == first + second);
    assert(atomic_load(&process_reuse.held) == first + second);

    // A different element type can use the exact same allocation size.
    Array *words = csxx_array(64, 4, NULL);
    assert(words == packet && words->object.identity != identity && words->stride == 4);
    assert(!words->storage && atomic_load(&words->owners) == 1);
    for (int i = 0; i < 256; ++i) assert(words->data[i] == 0);
    assert(reuse.array_retained == second && atomic_load(&process_reuse.held) == second);
    Frame *frame = roots(1);
    frame->roots[0] = words;
    csxx_gc_collect(frame);
    assert(reuse.array_retained == second);
    free(frame);

    // The worker drops its own reference. A proxy still owns the bytes.
    Job reader = {0};
    Array *proxy = (Array *)(uintptr_t)copy_shared(&reader, words);
    csxx_gc_collect(NULL);
    assert(array_storage(proxy) == words && atomic_load(&words->owners) == 1);
    assert(reuse.array_retained == second);
    dispose_objects(reader.objects);
    trim_reuse(1);
    assert(!reuse.array_retained && !atomic_load(&process_reuse.held));

    // A rental, a matrix, a traced vector and non-bin sizes are ineligible.
    static const int64_t layout[] = {1, 0};
    csxx_array(32, 8, layout);
    csxx_matrix(16, 16, 1, NULL);
    csxx_pool_return(csxx_pool_rent(256), 0);
    csxx_array(257, 1, NULL);
    csxx_array(1024, 1, NULL);
    csxx_gc_collect(NULL);
    assert(!reuse.array_retained);

    process_reuse.limit = first - 1;
    csxx_array(256, 1, NULL);
    csxx_gc_collect(NULL);
    assert(!reuse.array_retained && !atomic_load(&process_reuse.held));
    process_reuse.limit = first;
    csxx_array(256, 1, NULL);
    csxx_gc_collect(NULL);
    assert(reuse.array_retained == first);
    detach_heap(&owner);
    assert(!reuse.array_retained && !reuse.array_limit && !atomic_load(&process_reuse.held));
    assert(!owner.objects && !owner.bytes);
    process_reuse.tracked = 0;
    process_reuse.limit = 0;
}

int main(int argc, char **argv) {
    assert(atexit(assert_stopped) == 0);
    if (argc == 2) {
        uint64_t args[] = {UINT64_MAX, 0};
        if (!strcmp(argv[1], "fatal")) csxx_task_start(on_exit_worker, 2, args, 0, 0);
        else if (!strcmp(argv[1], "overlap")) csxx_task_start_tokens(child, 2, args, 2, 2, 0);
        else if (!strcmp(argv[1], "range")) csxx_task_start_tokens(child, 2, args, 0, 4, 0);
        else if (!strcmp(argv[1], "forged")) csxx_cancel(csxx_object(8, NULL, 17));
        else if (!strcmp(argv[1], "continuations")) continuations();
#ifdef _WIN32
        else if (!strcmp(argv[1], "precise") || !strcmp(argv[1], "fallback")) {
            int fallback = !strcmp(argv[1], "fallback");
            deadline_waiter.unavailable = fallback;
            continuations();
            lock_pool();
            assert((deadline_waiter.thread == NULL) == fallback);
            unlock_pool();
        }
#endif
        else if (!strcmp(argv[1], "timer")) csxx_park(NULL, NULL, NULL, -1, 1);
        else if (!strcmp(argv[1], "null")) csxx_park(NULL, NULL, NULL, 0, 0);
        else return 2;
        return 0;
    }
#ifdef CSXX_DARWIN_WAITERS
    waiter_reuse();
#endif
    budget_round_trip();
    array_cache_rules();
    serial_reuse();
    failed_expansion();
    reject_at_capacity();
    concurrent_expansion();
    collection_pressure();
    shared_round_trip();
    for (int i = 0; i < 10; ++i) round_trip();
    for (int i = 0; i < 5; ++i) cancellation_round_trip();
    saturation();
    for (int i = 0; i < WORKERS; ++i) {
        CancelToken *token = csxx_cancel_new(17);
        csxx_cancel(token);
        uint64_t args[] = {1, (uint64_t)(uintptr_t)token};
        csxx_task_start_tokens(on_exit_worker, 2, args, 0, 2, 1);
    }
    return 0; // The process exit handler must join every remaining worker.
}
