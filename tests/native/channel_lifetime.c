#define CSXX_TEST_TASKS 1
#define CSXX_TASKS 1
#define CSXX_QUEUE 1
#define CSXX_CHANNELS 1
#include "../../runtime/csxx.c"
#include "../../runtime/tasks.c"
#include "../../runtime/groups.c"
#include "../../runtime/queue.c"
#include "../../runtime/channels.c"
#include <assert.h>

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

// Explicit GC roots allow the test to retain exactly the reader, the token
// or the completion promise. No other operation may keep native jobs alive.
int main(void) {
    Frame *roots = calloc(1, sizeof(Frame) + 3 * sizeof(void *));
    assert(roots);
    string_result_pressure(roots);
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
    free(roots);
    return 0;
}
