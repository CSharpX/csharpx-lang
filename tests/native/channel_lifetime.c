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

// Explicit GC roots allow the test to retain exactly the reader, the token
// or the completion promise. No other operation may keep native jobs alive.
int main(void) {
    Frame *roots = calloc(1, sizeof(Frame) + 3 * sizeof(void *));
    assert(roots);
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
