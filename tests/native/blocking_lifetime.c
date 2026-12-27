// Deterministic tests for the wait list, failure to start a replacement,
// and disposal of parked workers whose managed task handles have died.
#define CSXX_TEST_TASKS 1
#define CSXX_TASKS 1
#define CSXX_QUEUE 1
#include "../../runtime/csxx.c"
#include "../../runtime/transfer.c"
#include "../../runtime/tasks.c"
#include "../../runtime/groups.c"
#include "../../runtime/queue.c"
#include <assert.h>

static uint64_t wait_for_item(const uint64_t *args) {
    void *queue = (void *)(uintptr_t)args[0];
    void *token = (void *)(uintptr_t)args[1];
    uint64_t item;
    int status = csxx_queue_wait_take(queue, &item, -1, token);
    assert(item == 0);
    return (uint64_t)status;
}

static void check_stopped(void) {
    assert(!queue_waits && !pool.blocked && !pool.count && !pool.outstanding);
    assert(!atomic_load(&active_workers) && !atomic_load(&live_jobs));
    assert(!atomic_load(&live_cancel_states));
}

static void wait_for_parked(int count) {
    int64_t deadline = task_now() + 5000;
    for (;;) {
        lock_pool();
        int blocked = pool.blocked;
        unlock_pool();
        if (blocked == count) return;
        assert(task_now() < deadline);
        csxx_sleep(1);
    }
}

int main(void) {
    assert(atexit(check_stopped) == 0);
    // The sanitizer harness provides one compute worker for this fixture.
    assert(worker_limit() == 1);
    void *queue = csxx_queue_new(100);
    void *cancel = csxx_cancel_new(101);
    uint64_t args[] = {(uintptr_t)queue, (uintptr_t)cancel};

    // Reserve the first worker before forbidding just the replacement.
    Task *denied = start_job(wait_for_item, 2, args, 0, 2, 1, 0, 1);
    lock_pool();
    deny_worker_start = 1;
    ready_job(denied->job);
    unlock_pool();
    assert(csxx_task_wait(denied) == (uint64_t)QUEUE_UNAVAILABLE);
    lock_pool();
    deny_worker_start = 0;
    assert(!queue_waits && !pool.blocked);
    unlock_pool();

    // The last runnable worker must still accept and finish jobs.
    Task *readers[8];
    for (int i = 0; i < 8; ++i) {
        readers[i] = csxx_task_start_shared(wait_for_item, 2, args, 0, 2, 1, 0);
        wait_for_parked(i + 1);
    }
    Task *excess = csxx_task_start_shared(wait_for_item, 2, args, 0, 2, 1, 0);
    assert(csxx_task_wait(excess) == (uint64_t)QUEUE_UNAVAILABLE);
    lock_pool();
    assert(pool.count == 9 && pool.blocked == 8);
    unlock_pool();
    csxx_cancel(cancel);
    for (int i = 0; i < 8; ++i)
        assert(csxx_task_wait(readers[i]) == (uint64_t)QUEUE_CANCELED);
    csxx_gc_collect(NULL);
    assert(!atomic_load(&live_cancel_states));

    // Releasing every parent root leaves the only references in the
    // parked job. Normal process shutdown must wake and drain it.
    args[0] = (uintptr_t)csxx_queue_new(100);
    args[1] = (uintptr_t)csxx_cancel_new(101);
    assert(csxx_task_start_shared(wait_for_item, 2, args, 0, 2, 1, 0));
    wait_for_parked(1);
    csxx_gc_collect(NULL);
    assert(atomic_load(&live_jobs) == 1 && atomic_load(&live_cancel_states) == 1);
    return 0;
}
