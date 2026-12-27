#define CSXX_TEST_TASKS 1
#define CSXX_TASKS 1
#define CSXX_QUEUE 1
#define CSXX_NATIVE_TRANSFERS 1
#define CSXX_CHANNELS 1
#include "../../runtime/csxx.c"
#include "../../runtime/native_mem.c"
#include "../../runtime/transfer.c"
#include "../../runtime/tasks.c"
#include "../../runtime/groups.c"
#include "../../runtime/queue.c"
#include "../../runtime/channels.c"
#include <assert.h>

static void reuse_bounded_storage(void) {
    void *handle = csxx_queue_new(100);
    csxx_channel_init(handle, QUEUE_SLOTS);
    QueueState *q = queue_state(handle);
    for (int i = 0; i < QUEUE_SLOTS; ++i) assert(channel_push(q, (uint64_t)i, 0));
    QueueBlock *first = q->head;
    for (uint64_t i = 0; i < 4096; ++i) {
        uint64_t bits;
        assert(channel_read(q, 1, &bits) && bits == i);
        assert(channel_push(q, i + QUEUE_SLOTS, 0));
        assert(q->head == first && q->tail == first && !first->next);
    }
    csxx_gc_collect(NULL);
    assert(!channels && !bytes);
}

static uint64_t send_large(const uint64_t *args) {
    static const char data[TASK_CHARGE] = "payload";
    Text *value = csxx_string(data, sizeof data);
    return channel_push(queue_state((void *)(uintptr_t)args[0]), (uintptr_t)value, 1);
}

static void string_result_pressure(Frame *roots) {
    roots->count = 2;
    void *r = roots->roots[0] = csxx_queue_new(100);
    void *w = roots->roots[1] = csxx_queue_new(101);
    csxx_channel_init(r, 0);
    csxx_channel_bind(w, r);
    csxx_gc_collect(roots);

    // A worker delivers to a dropped read. The detached string belongs to
    // the promise, so neither the sender nor the receiver accounts for it
    // in its ordinary allocation threshold.
    Task *dropped = csxx_channel_async(r, CHANNEL_READ, 0, 1, NULL, 42, 43);
    uint64_t arg = (uintptr_t)w;
    Task *sender = csxx_task_start_shared(send_large, 1, &arg, 0, 0, 1, 0);
    assert(csxx_task_wait(sender) == 1);
    assert(csxx_task_ready(dropped) && dropped->job->bytes >= TASK_CHARGE);
    assert(csxx_gc_due == stress);
    Task *kept = roots->roots[2] = csxx_channel_async(r, CHANNEL_READ, 0, 1, NULL, 42, 43);
    roots->count = 3;
    assert(csxx_gc_due);
    csxx_gc_collect(roots);
    assert(atomic_load(&live_jobs) == 1);
    assert(!csxx_task_ready(kept));
    assert(channel_push(queue_state(w), (uintptr_t)csxx_string("ok", 2), 1));
    Text *value = (Text *)(uintptr_t)csxx_task_wait(kept);
    assert(value->bytes == 2 && !memcmp(value->data, "ok", 2));

    // Sub-threshold result copies still need a bounded batch of launches.
    roots->roots[2] = csxx_string("small", 5);
    csxx_gc_collect(roots);
    for (int i = 1; i <= 32; ++i) {
        assert(csxx_channel_async(r, CHANNEL_READ, 0, 1, NULL, 42, 43));
        assert(channel_push(queue_state(w), (uintptr_t)roots->roots[2], 1));
        assert(csxx_gc_due == (stress || i % 16 == 0));
        if (csxx_gc_due) {
            csxx_gc_collect(roots);
            assert(!atomic_load(&live_jobs));
        }
    }
    csxx_gc_collect(NULL);
    assert(!channels && !bytes && !atomic_load(&live_jobs));
}

static void readiness_pressure(Frame *roots, int op) {
    // A live array raises the ordinary collection interval above the size
    // of a full channel's worth of managed Task handles.
    roots->count = 5;
    void *r = roots->roots[0] = csxx_queue_new(100);
    void *w = roots->roots[1] = csxx_queue_new(101);
    CancelToken *token = roots->roots[2] = csxx_cancel_new(102);
    roots->roots[3] = csxx_array(MAX_JOBS * sizeof(Task), 1, NULL);
    csxx_channel_init(r, 0);
    csxx_channel_bind(w, r);
    void *endpoint = op == CHANNEL_READABLE ? r : w;
    Task *kept = roots->roots[4] = csxx_channel_async(endpoint, op, 0, 0, token, 42, 43);
    csxx_gc_collect(roots);
    assert(threshold - bytes > MAX_JOBS * sizeof(Task));

    // No peer makes progress. Poll only when the runtime requests it.
    for (int i = 0; i < MAX_JOBS; ++i) {
        Task *watch = csxx_channel_async(endpoint, op, 0, 0, token, 42, 43);
        assert(watch && !csxx_task_ready(watch));
        if (csxx_gc_due) csxx_gc_collect(roots);
    }
    csxx_gc_collect(roots);
    assert(queue_state(r)->channel->pending == 1 && !csxx_task_ready(kept));
    assert(atomic_load(&token->state->references) == 2 && atomic_load(&live_jobs) == 1);
    csxx_cancel(token);
    csxx_gc_collect(roots);
    assert(!csxx_pending && csxx_task_ready(kept));
    assert(!csxx_task_wait(kept) && csxx_pending && ((Instance *)csxx_pending)->class_tag == 42);
    csxx_pending = NULL;
    csxx_gc_collect(NULL);
    assert(!channels && !bytes && !atomic_load(&live_jobs) && !atomic_load(&live_cancel_states));
}

static size_t subscriptions(Task *task) {
    size_t count = 0;
    for (struct Observer *node = task->job->observers; node; node = node->next) ++count;
    return count;
}

static void group_pressure(Frame *roots, int any) {
    static const int64_t references[] = {1, 0};
    enum { WIDTH = 64, ROUNDS = 2048 };
    roots->count = 5;
    void *reader = roots->roots[0] = csxx_queue_new(100);
    CancelToken *token = roots->roots[1] = csxx_cancel_new(102);
    Array *inputs = roots->roots[2] = csxx_array(WIDTH, sizeof(Task *), references);
    roots->roots[3] = csxx_array(4 * min_interval, 1, NULL);
    csxx_channel_init(reader, 0);
    for (int i = 0; i < WIDTH; ++i)
        ((Task **)inputs->data)[i] = csxx_channel_async(reader, CHANNEL_READ, 0, 0, token, 42, 43);
    Task *read = ((Task **)inputs->data)[0];
    Task *kept = roots->roots[4] = csxx_when(inputs, any, 0, NULL, 42);
    csxx_gc_collect(roots);
    assert(threshold - bytes > ROUNDS * kept->object.size);
    assert(subscriptions(read) == 1);

    assert(((Group *)kept)->signal->used == WIDTH);

    // Every group observes the same set of distinct pending reads.
    // The ordinary managed threshold alone would let every observer survive.
    for (int i = 0; i < ROUNDS; ++i) {
        Task *dropped = csxx_when(inputs, any, 0, NULL, 42);
        assert(dropped && !csxx_task_ready(dropped));
        if (csxx_gc_due) {
            csxx_gc_collect(roots);
            assert(subscriptions(read) == 1 && !csxx_task_ready(kept));
        }
    }
    assert((subscriptions(read) - 1) * WIDTH * sizeof(struct Observer) < min_interval);
    assert(queue_state(reader)->channel->pending == WIDTH && !csxx_cancelled(token));

    // Cancel while some dropped groups may still be subscribed.
    csxx_cancel(token);
    assert(csxx_task_ready(kept) && !subscriptions(read));
    if (any) {
        Task *won = (Task *)(uintptr_t)csxx_task_wait(kept);
        assert(won && csxx_task_ready(won) && !csxx_pending);
        assert(!csxx_task_wait(won));
    } else {
        assert(!csxx_task_wait(kept));
    }
    assert(csxx_pending && ((Instance *)csxx_pending)->class_tag == 42);
    csxx_pending = NULL;
    csxx_gc_collect(roots);
    Task *cached = csxx_when(inputs, any, 0, NULL, 42);
    assert(cached && !cached->group && !task_pressure && csxx_gc_due == stress);
    csxx_gc_collect(NULL);
    assert(!channels && !bytes && !atomic_load(&live_jobs) && !atomic_load(&live_cancel_states));
}

// The array may change after registration. Deduplicate notifications even
// across nonadjacent aliases, never the snapshot or the positional results.
static void group_aliases(Frame *roots) {
    static const int64_t references[] = {1, 0};
    void *r = csxx_queue_new(100), *w = roots->roots[0] = csxx_queue_new(101);
    csxx_channel_init(r, 0);
    csxx_channel_bind(w, r);
    Task *a = csxx_channel_async(r, CHANNEL_READ, 0, 0, NULL, 42, 43);
    Task *b = csxx_channel_async(r, CHANNEL_READ, 0, 0, NULL, 42, 43);
    Task *cached = allocate(sizeof(Task), GC_TASK);
    cached->result = 7;
    Array *inputs = csxx_array(6, sizeof(Task *), references);
    // Large duplicate runs keep their complete managed snapshot, with
    // just one native observer and one notification for this group.
    Array *many = csxx_array(4096, sizeof(Task *), references);
    for (int i = 0; i < 4096; ++i) ((Task **)many->data)[i] = a;
    size_t initial = task_pressure;
    Task *repeated = roots->roots[3] = csxx_when(many, 0, 0, NULL, 42);
    assert(task_pressure - initial == sizeof(Job) + sizeof(Signal) + sizeof(struct Observer));
    assert(subscriptions(a) == 1 && ((Group *)repeated)->count == 4096);

    Task *items[] = {a, a, cached, b, a, b};
    memcpy(inputs->data, items, sizeof items);
    size_t before = task_pressure;
    Task *all = roots->roots[1] = csxx_when(inputs, 0, sizeof(int), NULL, 42);
    assert(task_pressure - before == sizeof(Job) + sizeof(Signal) + 4 * sizeof(struct Observer));
    assert(((Group *)all)->signal->used == 2);
    assert(csxx_task_wait(csxx_when(inputs, 1, 0, NULL, 42)) == (uintptr_t)cached);
    ((Task **)inputs->data)[2] = b;
    Task *any = roots->roots[2] = csxx_when(inputs, 1, 0, NULL, 42);
    assert(subscriptions(a) == 3 && subscriptions(b) == 2);
    memset(inputs->data, 0, sizeof items);
    roots->count = 4;
    csxx_gc_collect(roots);
    assert(channel_push(queue_state(w), 11, 0));
    assert(csxx_task_wait(any) == (uintptr_t)a && !csxx_pending);
    assert(csxx_task_ready(repeated) && !csxx_task_wait(repeated) && !csxx_pending);
    assert(!csxx_task_ready(all) && subscriptions(b) == 1);
    csxx_gc_collect(roots);
    assert(channel_push(queue_state(w), 13, 0));
    Array *result = (Array *)(uintptr_t)csxx_task_wait(all);
    const int expected[] = {11, 11, 7, 13, 11, 13};
    assert(result && !csxx_pending && !memcmp(result->data, expected, sizeof expected));
    csxx_gc_collect(NULL);
    assert(!channels && !bytes && !atomic_load(&live_jobs));
}

static uint64_t settle_read(const uint64_t *args) {
    void *token = (void *)(uintptr_t)args[1];
    if (args[2]) csxx_cancel(token);
    uint64_t sent = send_large(args);
    if (!args[2]) csxx_cancel(token);
    return sent;
}

// Both groups own the same input, twice. A deferred worker holds the last
// endpoint and token wrapper after the caller drops its original arguments.
static void grouped_publication(Frame *roots, int cancel_first) {
    static const int64_t references[] = {1, 0};
    void *r = csxx_queue_new(100), *w = csxx_queue_new(101);
    void *token = csxx_cancel_new(102);
    csxx_channel_init(r, 0);
    csxx_channel_bind(w, r);
    Task *read = csxx_channel_async(r, CHANNEL_READ, 0, 1, token, 42, 43);
    Array *inputs = csxx_array(2, sizeof(Task *), references);
    for (int i = 0; i < 2; ++i) *(Task **)csxx_at(inputs, i, sizeof(Task *)) = read;
    Task *any = roots->roots[0] = csxx_when(inputs, 1, 0, NULL, 42);
    Task *all = roots->roots[1] = csxx_when(inputs, 0, sizeof(Text *), references, 42);
    assert(subscriptions(read) == 2);
    uint64_t args[] = {(uintptr_t)w, (uintptr_t)token, (uint64_t)cancel_first};
    Task *worker = roots->roots[2] = start_job(settle_read, 3, args, 0, 2, 1, 0, 1);
    roots->count = 3;
    csxx_gc_collect(roots);
    assert(!csxx_task_ready(any) && !csxx_task_ready(all));
    uint64_t before = atomic_load(&large_result_epoch);
    lock_pool();
    ready_job(worker->job);
    unlock_pool();
    csxx_gc_collect(roots);
    assert(csxx_task_wait(worker) == (uint64_t)!cancel_first);
    assert(atomic_load(&large_result_epoch) == before + !cancel_first);
    assert(!channels && !atomic_load(&live_cancel_states));

    roots->count = 2;
    csxx_gc_collect(roots);
    assert(!csxx_pending && csxx_task_wait(any) == (uintptr_t)read);
    Array *values = (Array *)(uintptr_t)csxx_task_wait(all);
    void *error = csxx_pending;
    csxx_pending = NULL;
    csxx_gc_collect(roots);
    Text *value = (Text *)(uintptr_t)csxx_task_wait(read);
    if (cancel_first) {
        assert(!values && !value && error && csxx_pending == error && ((Instance *)error)->class_tag == 42);
        csxx_pending = NULL;
    } else {
        assert(!error && !csxx_pending && value && value->bytes == TASK_CHARGE);
        assert(!memcmp(value->data, "payload", 7));
        for (int i = 0; i < 2; ++i) assert(*(Text **)csxx_at(values, i, sizeof(Text *)) == value);
    }
    csxx_gc_collect(NULL);
    assert(!bytes && !atomic_load(&live_jobs));
}

// Explicit GC roots allow the test to retain exactly the reader, the token
// or the completion promise. No other operation may keep native jobs alive.
// Validate the handle table itself. Process exit and a clean managed heap
// cannot show whether a canceled native transfer released the allocation.
static int disposed(int kind, int64_t pair[2]) {
    return kind == QUEUE_NATIVE_BUFFER ? csxx_native_buf_is_disposed(pair[0], pair[1])
                                       : csxx_native_arena_is_disposed(pair[0], pair[1]);
}

static void owner_lifetime(Frame *roots, int kind, int mode) {
    int64_t pair[2];
    pair[0] = kind == QUEUE_NATIVE_BUFFER ? csxx_native_buf_alloc(32, 4, 1, &pair[1])
                                          : csxx_native_arena_create(128, &pair[1]);
    assert(!disposed(kind, pair));
    roots->count = 2;
    void *r = roots->roots[0] = csxx_queue_new(100);
    void *w = roots->roots[1] = csxx_queue_new(101);
    csxx_channel_init(r, mode >= 5 && mode <= 7 ? 1 : 0);
    csxx_channel_bind(w, r);
    Instance *box = csxx_object(sizeof pair, NULL, 0);
    memcpy(box->data, pair, sizeof pair);
    void *token = csxx_cancel_new(102);
    Task *read = NULL;
    if (mode == 0) csxx_cancel(token);
    if (mode == 1) csxx_channel_complete(w);
    if (mode >= 8) {
        read = csxx_channel_async(r, CHANNEL_READ, 0, kind, NULL, 42, 43);
        if (mode == 10) {
            // The reader disappears while the operation is parked.
            roots->roots[2] = box;
            roots->roots[3] = token;
            roots->count = 4;
            csxx_gc_collect(roots);
            read = NULL;
        }
    }
    if (mode == 2) {
        assert(!csxx_queue_push(w, (uintptr_t)box, kind));
    } else {
        assert(csxx_channel_async(w, CHANNEL_WRITE, (uintptr_t)box, kind, token, 42, 43));
    }
    assert(disposed(kind, pair));
    memcpy(pair, box->data, sizeof pair);
    if (mode == 3) csxx_cancel(token);
    if (mode == 4) csxx_channel_complete(w);
    if (mode == 6 || mode == 7)
        read = csxx_channel_async(r, CHANNEL_READ, 0, kind, NULL, 42, 43);
    int claimed = mode == 7 || mode == 9;
    if (claimed) {
        Instance *received = (Instance *)(uintptr_t)csxx_task_wait(read);
        assert(!csxx_pending && received && received->object.kind == GC_NATIVE_TRANSFER);
        assert(!memcmp(received->data, pair, sizeof pair));
        assert(csxx_task_take_native(read) == (uintptr_t)received);
        assert(received->object.kind == GC_NATIVE_CLAIMED);
    }
    if (mode <= 4 || mode == 10) assert(disposed(kind, pair));
    else assert(!disposed(kind, pair));
    csxx_gc_collect(NULL);
    csxx_gc_collect(NULL);
    assert(!channels && !bytes && !atomic_load(&live_jobs));
    assert(disposed(kind, pair) == !claimed);
    if (claimed) release_native_payload(kind, (const unsigned char *)pair);
    assert(disposed(kind, pair));
}

static uint64_t send_back(const uint64_t *args) {
    return csxx_worker_transfer(args[0], (int32_t)args[1], 1);
}

// Inspect the actual generations after worker admission and GC. An
// unobserved result or rejected launch must not strand native storage.
static void worker_lifetime(int kind, int mode) {
    int64_t pair[2];
    pair[0] = kind == QUEUE_NATIVE_BUFFER ? csxx_native_buf_alloc(32, 4, 1, &pair[1])
                                          : csxx_native_arena_create(128, &pair[1]);
    Instance *box = csxx_object(sizeof pair, NULL, 0);
    memcpy(box->data, pair, sizeof pair);
    uint64_t args[] = {csxx_worker_transfer((uintptr_t)box, kind, 0), (uint64_t)kind};
    assert(disposed(kind, pair));
    memcpy(pair, box->data, sizeof pair);
    assert(!disposed(kind, pair));
    lock_pool();
    int saved = pool.max_jobs;
    if (mode == 2) pool.max_jobs = 0;
    unlock_pool();
    Task *task = csxx_task_start_shared(send_back, 2, args, 0, 0, 1, 2);
    if (mode == 2) {
        lock_pool();
        pool.max_jobs = saved;
        unlock_pool();
        assert(!task && disposed(kind, pair));
    } else {
        assert(task);
        Instance *received = (Instance *)(uintptr_t)csxx_task_wait(task);
        assert(received && !csxx_pending && disposed(kind, pair));
        memcpy(pair, received->data, sizeof pair);
        assert(!disposed(kind, pair));
        if (mode == 1) assert(csxx_task_take_native(task) == (uintptr_t)received);
    }
    csxx_gc_collect(NULL);
    assert(!bytes && !atomic_load(&live_jobs));
    assert(disposed(kind, pair) == (mode != 1));
    if (mode == 1) release_native_payload(kind, (const unsigned char *)pair);
    assert(disposed(kind, pair));
}

int main(void) {
    Frame *roots = calloc(1, sizeof(Frame) + 5 * sizeof(void *));
    assert(roots);
    for (int kind = QUEUE_NATIVE_BUFFER; kind <= QUEUE_NATIVE_ARENA; ++kind)
        for (int mode = 0; mode <= 10; ++mode) owner_lifetime(roots, kind, mode);
    reuse_bounded_storage();
    string_result_pressure(roots);
    readiness_pressure(roots, CHANNEL_READABLE);
    readiness_pressure(roots, CHANNEL_WRITABLE);
    group_pressure(roots, 0);
    group_pressure(roots, 1);
    group_aliases(roots);
    for (int round = 0; round < 32; ++round) grouped_publication(roots, round & 1);
    for (int round = 0; round < 100; ++round) {
        roots->count = 3;
        void *r = roots->roots[0] = csxx_queue_new(100);
        void *w = roots->roots[1] = csxx_queue_new(101);
        void *t = roots->roots[2] = csxx_cancel_new(102);
        csxx_channel_init(r, 0);
        csxx_channel_bind(w, r);
        (void)csxx_channel_completion(r);
        for (int i = 0; i < 64; ++i) {
            assert(csxx_channel_async(r, CHANNEL_READABLE, 0, 0, t, 42, 43));
            assert(csxx_channel_async(w, CHANNEL_WRITABLE, 0, 0, t, 42, 43));
        }
        csxx_gc_collect(roots);
        assert(atomic_load(&live_jobs) == 1);
        assert(queue_state(r)->channel->pending == 1);
        for (int i = 0; i < 64; ++i)
            assert(csxx_channel_async(w, CHANNEL_WRITE, (uintptr_t)csxx_string("payload", 7),
                                      1, t, 42, 43));
        csxx_gc_collect(roots);
        assert(atomic_load(&live_jobs) == 65);
        if (round % 3 == 0) csxx_cancel(t);
        else if (round % 3 == 1) csxx_channel_complete(w);
        else {
            // The completion promise outlives both endpoints.
            roots->count = 1;
            roots->roots[0] = csxx_channel_completion(r);
        }
        csxx_gc_collect(roots);
        csxx_gc_collect(NULL);
        assert(!channels);
        assert(!bytes);
        assert(!atomic_load(&live_jobs));
        assert(!atomic_load(&live_cancel_states));
    }
    for (int kind = QUEUE_NATIVE_BUFFER; kind <= QUEUE_NATIVE_ARENA; ++kind)
        for (int mode = 0; mode < 3; ++mode) worker_lifetime(kind, mode);
    free(roots);
    return 0;
}
