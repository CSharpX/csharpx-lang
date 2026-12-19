// Differential replay of a single worker's suspension. Use the actual
// scheduler operations without starting background workers. Each command
// names one possible serialization at pool_lock or one dispatch attempt.
#define CSXX_TASKS 1
#include "../runtime/csxx.c"
#include "../runtime/tasks.c"
#include "../runtime/groups.c"

typedef struct {
    CancelToken *token;
    int *resumes;
    int *observed;
} ProbeFrame;

static void probe_resume(void *opaque) {
    ProbeFrame *probe = opaque;
    ++*probe->resumes;
    *probe->observed = probe->token && csxx_cancelled(probe->token);
    csxx_coro_result(opaque, 0);
}

static void signal_source(int delay, CancelToken *token, Job *dependency) {
    if (delay) {
        csxx_cancel(token);
    } else {
        if (task_ready(dependency)) FAIL("duplicate dependency publication");
        lock_pool();
        publish_ready(dependency);
        unlock_pool();
    }
}

static void replay(int delay, const char *events) {
    CancelState cancel = {0};
    atomic_init(&cancel.references, 1);
    atomic_init(&cancel.cancelled, 0);
    CancelToken token = {.object.kind = GC_TOKEN, .state = &cancel};
    Job dependency = {0}, worker = {0};
    atomic_init(&dependency.ready, 0);
    atomic_init(&worker.ready, 0);
    Task handle = {.object.kind = GC_TASK, .job = &dependency};
    int registered = 0, expired = 0, wakes = 0, resumes = 0, observed = 0;
    ProbeFrame *frame = csxx_frame_allocate(sizeof(ProbeFrame));
    *frame = (ProbeFrame){delay ? &token : NULL, &resumes, &observed};
    pool.outstanding = 1;
    running_job = &worker;
    if (!csxx_park(frame, probe_resume, delay ? (void *)&token : (void *)&handle, 1, delay))
        FAIL("fresh wait unexpectedly bypassed suspension");
    running_job = NULL;

    // At this point the continuation has yielded but has no shared links.
    for (const char *p = events; *p; ++p) {
        int before = pool.queued;
        if (*p == 's') {
            signal_source(delay, &token, &dependency);
        } else {
            lock_pool();
            switch (*p) {
            case 'p':
                if (registered) FAIL("duplicate registration");
                registered = 1;
                park_job(&worker);
                break;
            case 't':
                if (!delay) FAIL("timer poll on dependency");
                if (pool.sleeping) {
                    // This poll models a due deadline, independent of wall time.
                    wake_timer(pool.timers[0]);
                    expired = 1;
                }
                break;
            case 'd':
                // Empty dispatch would sleep. A dry poll is a stutter.
                if (pool.head) dispatch();
                break;
            default:
                FAIL("invalid schedule event");
            }
            unlock_pool();
        }
        if (pool.queued > before) wakes += pool.queued - before;
        if (pool.queued != (pool.head != NULL) || pool.head != pool.tail ||
            (pool.head && pool.head != &worker) || worker.next)
            FAIL("inconsistent ready queue");
        if (pool.sleeping != (cancel.timers != NULL) ||
            (pool.sleeping && (pool.timers[0] != &worker || cancel.timers != &worker ||
                               worker.continuation.cancel != &cancel)))
            FAIL("timer heap and token subscription disagree");
    }

    int signaled = delay ? csxx_cancelled(&token) : task_ready(&dependency);
    // publish_ready leaves a dormant waiter pointer on a completed job.
    int waiting = delay ? pool.sleeping : (!signaled && dependency.waiter == &worker);
    printf("%d %d %d %d %d %d %d %d\n", signaled, expired, waiting,
           pool.queued, wakes, resumes, observed, task_ready(&worker));

    // Finish partial histories using the same protocol after observation.
    // No timer, frame or queued job can escape its fixture.
    if (!signaled) signal_source(delay, &token, &dependency);
    lock_pool();
    if (!registered) park_job(&worker);
    if (pool.head) dispatch();
    unlock_pool();
    if (pool.sleeping || cancel.timers || pool.head || pool.tail || pool.queued ||
        pool.outstanding || resumes != 1 || !task_ready(&worker))
        FAIL("incomplete or duplicate resume");
}

int main(void) {
#ifdef _WIN32
    // Select the runtime's synchronous timer fallback so only the explicit
    // poll commands can deliver deadlines. No timer thread races a replay.
    deadline_waiter.unavailable = 1;
#endif
    int delay;
    char trace[16];
    while (scanf(" taskstate %d %15s", &delay, trace) == 2) {
        if (delay != 0 && delay != 1) return 2;
        replay(delay, strcmp(trace, "-") ? trace : "");
    }
    free(pool.timers);
    return feof(stdin) ? 0 : 2;
}
