// Appended to csxx.c for programs that use native tasks. The managed handle
// belongs exclusively to the caller. Workers receive a separate native job,
// never a pointer into a live caller's heap or root frames.
#ifdef _WIN32
#include <process.h>
typedef HANDLE TaskThread;
typedef CONDITION_VARIABLE TaskCondition;
static SRWLOCK pool_lock = SRWLOCK_INIT;
static TaskCondition work = CONDITION_VARIABLE_INIT, space = CONDITION_VARIABLE_INIT;
static void lock_pool(void) { AcquireSRWLockExclusive(&pool_lock); }
static void unlock_pool(void) { ReleaseSRWLockExclusive(&pool_lock); }
static void init_condition(TaskCondition *condition) { InitializeConditionVariable(condition); }
static void drop_condition(TaskCondition *condition) { (void)condition; }
static void wake_one(TaskCondition *condition) { WakeConditionVariable(condition); }
static void wake_all(TaskCondition *condition) { WakeAllConditionVariable(condition); }

static void wait_for(TaskCondition *condition) {
    if (!SleepConditionVariableSRW(condition, &pool_lock, INFINITE, 0))
        FAIL("cannot wait for task");
}

static int64_t task_now(void) { return csxx_timestamp() / 1000000; }

static int wait_ns(TaskCondition *condition, int64_t ns) {
    if (SleepConditionVariableSRW(condition, &pool_lock, (DWORD)((ns + 999999) / 1000000), 0)) return 1;
    if (GetLastError() == ERROR_TIMEOUT) return 0;
    FAIL("cannot wait for task deadline");
}
#else
typedef pthread_t TaskThread;

static int64_t task_now(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) FAIL("cannot read monotonic clock");
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

#if defined(__APPLE__) && __ENVIRONMENT_MAC_OS_X_VERSION_MIN_REQUIRED__ >= 101200
#define CSXX_DARWIN_WAITERS 1
#include <dispatch/dispatch.h>
#include <os/lock.h>

// Keep a private semaphore per blocked thread, rather than one per task.
// All queue changes and signals hold pool_lock. Only the sleeping thread
// recycles its node, after the signal or timeout has been accounted for.
typedef struct Waiter Waiter;
struct Waiter {
    Waiter *previous, *next;
    dispatch_semaphore_t gate;
    int linked;
};
typedef struct {
    Waiter *head, *tail;
} TaskCondition;
static Waiter *spare_waiters;
static TaskCondition work, space;
static os_unfair_lock pool_lock = OS_UNFAIR_LOCK_INIT;
static void lock_pool(void) { os_unfair_lock_lock(&pool_lock); }
static void unlock_pool(void) { os_unfair_lock_unlock(&pool_lock); }
static void init_condition(TaskCondition *condition) { *condition = (TaskCondition){0}; }
static void drop_condition(TaskCondition *condition) {
    if (condition->head) FAIL("task condition still in use");
}

static void unlink_waiter(TaskCondition *condition, Waiter *node) {
    if (node->previous) node->previous->next = node->next;
    else condition->head = node->next;
    if (node->next) node->next->previous = node->previous;
    else condition->tail = node->previous;
    node->linked = 0;
}

static void wake_one(TaskCondition *condition) {
    Waiter *node = condition->head;
    if (!node) return;
    unlink_waiter(condition, node);
    dispatch_semaphore_signal(node->gate);
}

static void wake_all(TaskCondition *condition) {
    while (condition->head) wake_one(condition);
}

static Waiter *link_waiter(TaskCondition *condition) {
    Waiter *node = spare_waiters;
    if (node) spare_waiters = node->next;
    else {
        node = malloc(sizeof *node);
        if (!node) FAIL("cannot allocate task waiter");
        node->gate = dispatch_semaphore_create(0);
        if (!node->gate) FAIL("cannot allocate task semaphore");
    }
    node->linked = 1;
    node->next = NULL;
    node->previous = condition->tail;
    if (condition->tail) condition->tail->next = node;
    else condition->head = node;
    condition->tail = node;
    return node;
}

static void recycle_waiter(TaskCondition *condition, Waiter *node, long timed_out) {
    if (node->linked) {
        unlink_waiter(condition, node);
    } else if (timed_out) {
        // A signal won the lock after our timeout. Drain its credit before
        // reusing this semaphore for an unrelated wait on another thread.
        if (dispatch_semaphore_wait(node->gate, DISPATCH_TIME_NOW))
            FAIL("missing task wakeup");
    }
    node->next = spare_waiters;
    spare_waiters = node;
}

static int wait_until(TaskCondition *condition, dispatch_time_t deadline) {
    Waiter *node = link_waiter(condition);
    unlock_pool();
    long timed_out = dispatch_semaphore_wait(node->gate, deadline);
    lock_pool();
    recycle_waiter(condition, node, timed_out);
    return !timed_out;
}

static void wait_for(TaskCondition *condition) {
    wait_until(condition, DISPATCH_TIME_FOREVER);
}

static int wait_ns(TaskCondition *condition, int64_t ns) {
    return wait_until(condition, dispatch_time(DISPATCH_TIME_NOW, ns));
}

static void release_waiters(void) {
    while (spare_waiters) {
        Waiter *node = spare_waiters;
        spare_waiters = node->next;
        dispatch_release(node->gate);
        free(node);
    }
}
#else
typedef pthread_cond_t TaskCondition;
static pthread_mutex_t pool_lock = PTHREAD_MUTEX_INITIALIZER;
static TaskCondition work = PTHREAD_COND_INITIALIZER, space = PTHREAD_COND_INITIALIZER;
static void lock_pool(void) { pthread_mutex_lock(&pool_lock); }
static void unlock_pool(void) { pthread_mutex_unlock(&pool_lock); }
static void init_condition(TaskCondition *condition) {
    if (pthread_cond_init(condition, NULL)) FAIL("cannot initialize task condition");
}
static void drop_condition(TaskCondition *condition) { pthread_cond_destroy(condition); }
static void wake_one(TaskCondition *condition) { pthread_cond_signal(condition); }
static void wake_all(TaskCondition *condition) { pthread_cond_broadcast(condition); }

static void wait_for(TaskCondition *condition) {
    if (pthread_cond_wait(condition, &pool_lock)) FAIL("cannot wait for task");
}

static int wait_ns(TaskCondition *condition, int64_t ns) {
    struct timespec deadline;
#if defined(__GLIBC__) && defined(__USE_GNU)
#if __GLIBC_PREREQ(2, 30)
#define CSXX_COND_CLOCKWAIT 1
#endif
#endif
#ifdef CSXX_COND_CLOCKWAIT
    if (clock_gettime(CLOCK_MONOTONIC, &deadline)) FAIL("cannot read monotonic clock");
#else
    if (clock_gettime(CLOCK_REALTIME, &deadline)) FAIL("cannot read clock");
#endif
    deadline.tv_nsec += (long)(ns % 1000000000);
    deadline.tv_sec += ns / 1000000000 + deadline.tv_nsec / 1000000000;
    deadline.tv_nsec %= 1000000000;
#ifdef CSXX_COND_CLOCKWAIT
    int status = pthread_cond_clockwait(condition, &pool_lock, CLOCK_MONOTONIC, &deadline);
#else
    int status = pthread_cond_timedwait(condition, &pool_lock, &deadline);
#endif
    if (status == ETIMEDOUT) return 0;
    if (status) FAIL("cannot wait for task deadline");
    return 1;
}
#endif
#endif

enum { MAX_WORKERS = 128, MAX_BACKLOG = 128, MAX_TASK_ARGS = 64, MAX_JOBS = 65536 };
static atomic_int active_workers;
static _Thread_local int in_worker;
typedef uint64_t (*TaskEntry)(const uint64_t *);
typedef struct Job Job;

// Each managed wrapper holds one reference. The scheduler also maintains
// a list of parked native timers under pool_lock. A suspended job retains
// its private heap, including the token wrapper, until it resumes.
typedef struct {
    atomic_size_t references;
    atomic_int cancelled;
    Job *timers;
#ifdef CSXX_FILES
    Job *files;
#endif
#ifdef CSXX_CHANNELS
    struct ChannelWait *channels;
#endif
} CancelState;

#ifdef CSXX_QUEUE
static void cancel_queue_waits(CancelState *state);
#endif

#ifdef CSXX_CHANNELS
static void cancel_channels(CancelState *state);
static void discard_channel_watch(Job *job);
static void shutdown_channels(void);
#endif

typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    CancelState *state;
} CancelToken;

_Static_assert(offsetof(CancelToken, class_tag) == offsetof(Instance, class_tag) &&
               offsetof(CancelToken, state) == offsetof(Instance, data),
               "cancellation token ABI mismatch");

#ifdef CSXX_TEST_TASKS
static atomic_size_t live_cancel_states;
static atomic_size_t live_jobs;
static atomic_int blocked_submissions;
static atomic_int deny_worker_start;
#endif

void *csxx_cancel_new(uint64_t class_tag) {
    CancelToken *token = allocate(sizeof(CancelToken), GC_TOKEN);
    token->class_tag = class_tag;
    token->state = malloc(sizeof(CancelState));
    if (!token->state) FAIL("out of memory");
    atomic_init(&token->state->references, 1);
    atomic_init(&token->state->cancelled, 0);
    token->state->timers = NULL;
#ifdef CSXX_FILES
    token->state->files = NULL;
#endif
#ifdef CSXX_CHANNELS
    token->state->channels = NULL;
#endif
#ifdef CSXX_TEST_TASKS
    atomic_fetch_add(&live_cancel_states, 1);
#endif
    return token;
}

static CancelToken *checked_token(void *value) {
    Object *object = value;
    if (!object || object->kind != GC_TOKEN) FAIL("expected a cancellation token");
    return value;
}

int32_t csxx_cancelled(void *value) {
    CancelState *state = checked_token(value)->state;
    return atomic_load_explicit(&state->cancelled, memory_order_acquire);
}

static void release_cancel_state(CancelState *state) {
    if (atomic_fetch_sub_explicit(&state->references, 1, memory_order_acq_rel) == 1) {
#ifdef CSXX_TEST_TASKS
        atomic_fetch_sub(&live_cancel_states, 1);
#endif
        free(state);
    }
}

static void release_token(Object *object) {
    release_cancel_state(((CancelToken *)object)->state);
}

typedef void (*TaskResume)(void *);

typedef struct {
    TaskResume resume;
    void *frame;
    Job *dependency;
    CancelState *cancel;
    Job *timer_prev, *timer_next;
    int64_t deadline; // Monotonic nanoseconds for parked delays.
    uint64_t result;
    int complete, timer_index;
} Continuation;

struct Job {
    Job *next, *waiter;
    struct Observer *observers;
    // A queued file request cannot yet have a continuation. Its queue
    // links exist only under pool_lock and are cleared before dispatch.
    union {
        Continuation continuation;
#ifdef CSXX_FILES
        struct {
            Job *prev, *token_prev, *token_next;
            CancelState *token;
        } file;
#endif
    };
    int abandoned, owner_waiting;
    void *external_result;
#ifdef CSXX_CHANNELS
    struct ChannelWait *channel_watch;
#endif
    size_t threshold, budget, peak, collections, reclaimed, task_pressure;
    GcProfile *profile;
    uint64_t seen_large_result;
    int due;
    TaskCondition done;
    TaskEntry entry;
    atomic_int ready;
    int stress, result_ref;
    // These fields hold the private input heap before launch, and the live
    // result graph after the worker's final collection.
    Object *objects, *tail;
    ThreadSlot *thread_slots;
#ifdef CSXX_FFI
    DelegateSlot *delegate_slots;
#endif
    size_t bytes;
    uint64_t result;
    void *error;
    uint64_t args[];
};

typedef struct {
    Object object;
    Job *job; // NULL once joined. Only the owner reads or writes the cache.
    int result_ref, group;
    uint64_t result;
    void *error;
#if defined(CSXX_POSTGRES) || defined(CSXX_LISTENER)
    // An async BEGIN or stream upgrade resolves to an object referencing its owner.
    // It stays on this heap even while the job is outstanding.
    Object *owner_result;
#endif
#ifdef CSXX_LISTENER
    ListenerTrace *listener_trace;
#endif
} Task;

static _Thread_local Job *running_job;
static _Thread_local Continuation main_continuation;

static Task *checked_task(void *value);
static void wait_for_job(Job *job);
// Implemented by groups.c in the same translation unit.
static void mark_group(Task *task);
static void discard_group(Task *task);
static void orphan_observers(Job *job);
static void publish_groups(Job *job);
static void resolve_group(Task *task);

static int task_ready(const Job *job) {
    return !job || atomic_load_explicit(&job->ready, memory_order_acquire);
}

enum { TASK_CHARGE = 64 * 1024 };

static GcProfile *new_job_profile(void) {
    GcProfile *p = calloc(1, sizeof *p);
    if (!p) FAIL("out of memory");
    CSXX_LOCK(profile_log);
    p->id = profile_heaps++;
    CSXX_UNLOCK(profile_log);
    return p;
}

static void free_job(Job *job) {
    if (job->profile) {
        profile_finish(job->profile, job->peak, job->bytes);
        free(job->profile);
    }
    free(job);
#ifdef CSXX_TEST_TASKS
    atomic_fetch_sub(&live_jobs, 1);
#endif
}

// Moving only a root would leave its children in the wrong heap. Join before
// touching any job output, then splice the entire graph into the owner's heap
// or into a private disposal list if the task was never awaited.
static Object *join_task(Task *task, Object *next, int keep) {
    Job *job = task->job;
    if (!job) return next;
    wait_for_job(job);
    if (job->tail) {
        job->tail->next = next;
        next = job->objects;
    }
    if (keep) {
        if (job->bytes > SIZE_MAX - bytes) FAIL("task result too large");
        bytes += job->bytes;
        if (bytes > peak) peak = bytes;
        if (profile && job->profile) {
            profile->counts.transferred_in += job->bytes;
            job->profile->counts.transferred_out = job->bytes;
        }
        if (stress || bytes >= threshold) request_gc();
        task->result_ref = job->result_ref;
        task->result = job->result;
        task->error = job->error;
#if defined(CSXX_POSTGRES) || defined(CSXX_LISTENER)
        if (task->owner_result && !job->error) {
            task->result_ref = 1;
            task->result = (uintptr_t)task->owner_result;
        }
        task->owner_result = NULL;
#endif
    }
    task->job = NULL;
    free_job(job);
    return next;
}

static Object *discard_task(Object *object, Object *next) {
    Task *task = (Task *)object;
#ifdef CSXX_LISTENER
    if (task->listener_trace) listener_trace_release(task->listener_trace);
#endif
    if (task->group) {
        discard_group(task);
        return next;
    }
    Job *job = task->job;
    if (job && !task_ready(job)) {
        // Never park the collector behind a child. The scheduler disposes
        // the private graph after the abandoned job and its cleanup finish.
        lock_pool();
        if (!task_ready(job)) {
            orphan_observers(job);
            job->abandoned = 1;
            task->job = NULL;
#ifdef CSXX_CHANNELS
            if (job->channel_watch) discard_channel_watch(job);
#endif
        }
        unlock_pool();
    }
    return join_task(task, next, 0);
}

static void mark_task(Object *object) {
    Task *task = (Task *)object;
    if (task->group) {
        mark_group(task);
        return;
    }
    // A retained handle can outlive its worker indefinitely. Reap completed
    // workers before the sweep and trace their cache without raising errors
    // until an explicit wait. A running worker still owns its entire graph.
    if (!task_ready(task->job)) {
#if defined(CSXX_POSTGRES) || defined(CSXX_LISTENER)
        mark(task->owner_result);
#endif
        return;
    }
    heap = join_task(task, heap, 1);
    mark(task->error);
    if (task->result_ref) mark((Object *)(uintptr_t)task->result);
}

// A coroutine invocation has one exclusive owner until it yields or
// completes. No other thread scans or frees its frame or private heap.
static Continuation *current_continuation(void) {
    return running_job ? &running_job->continuation : &main_continuation;
}

void *csxx_frame_allocate(uint64_t size) {
    void *frame = malloc((size_t)size);
    if (!frame) FAIL("cannot allocate coroutine frame");
    return frame;
}

// Called before llvm.coro.suspend. Record the dependency on the caller's
// state only. Publishing a waiter before the split function returns could
// let another worker resume it while this invocation still uses its frame.
int32_t csxx_park(void *frame, TaskResume resume, void *task, int32_t ms, int32_t delay) {
    Continuation *state = current_continuation();
    if (delay) {
        if (ms < 0) FAIL("negative sleep duration");
        if (!ms) return 0;
        // Delay uses this ABI slot for an optional cancellation token.
        // Only park_job may link the timer, after the coroutine has yielded.
        state->cancel = task ? checked_token(task)->state : NULL;
        // Preserve sub-millisecond submission time. Truncating both sides to
        // milliseconds could make a one-millisecond delay expire immediately.
        state->deadline = csxx_timestamp() + (int64_t)ms * 1000000;
    } else {
        Job *dependency = checked_task(task)->job;
        if (task_ready(dependency)) return 0;
        state->dependency = dependency;
    }
    state->frame = frame;
    state->resume = resume;
    return 1;
}

void csxx_coro_result(void *frame, uint64_t result) {
    Continuation *state = current_continuation();
    state->result = result;
    state->complete = 1;
    free(frame);
}

static void resume_coroutine(Continuation *state) {
    TaskResume resume = state->resume;
#ifdef CSXX_FILES
    // A parked owner has exclusive access to the handle until it resumes.
    // A synchronous wait, timer or already-ready task has no resume sample.
    if (profile && state->dependency && state->dependency->profile &&
        state->dependency->profile->io_kind)
        state->dependency->profile->resumed_ns = profile_now();
#endif
    void *frame = state->frame;
    state->resume = NULL;
    state->frame = NULL;
    state->dependency = NULL;
    state->deadline = 0;
    resume(frame);
    if (!state->complete && !state->resume) FAIL("invalid coroutine continuation");
}

// The initial heap, including argv, stays on this thread. The executable
// boundary waits for events, then invokes the stackless entry continuation.
int32_t csxx_main_status(void) {
    Continuation *state = &main_continuation;
    while (state->resume) {
        if (!state->dependency) FAIL("missing main task dependency");
        wait_for_job(state->dependency);
        resume_coroutine(state);
    }
    if (!state->complete) FAIL("missing entry point result");
    return (int32_t)state->result;
}

static void restore_heap(Job *job) {
    running_job = job;
    profile = job->profile;
    reuse.limit = task_reuse_limit;
    reuse.array_limit = task_array_limit;
    reuse.enabled = reuse.limit != 0 || reuse.array_limit != 0;
    heap = job->objects;
    thread_slots = job->thread_slots;
    job->thread_slots = NULL;
#ifdef CSXX_FFI
    delegate_slots = job->delegate_slots;
    job->delegate_slots = NULL;
#endif
    bytes = job->bytes;
    peak = job->peak;
    collections = job->collections;
    reclaimed = job->reclaimed;
    threshold = job->threshold;
    gc_budget = job->budget;
    stress = job->stress;
    csxx_gc_due = job->due;
    task_pressure = job->task_pressure;
    seen_large_result = job->seen_large_result;
    csxx_pending = job->error;
}

static void detach_heap(Job *job) {
    // Compiler safepoints are synchronous and cannot suspend in the middle
    // of tracing. A suspended frame retains its entire heap between polls.
    if (pending) FAIL("cannot suspend a running collector");
    trim_reuse(1);
    reuse.enabled = 0;
    reuse.array_limit = 0;
    job->objects = heap;
    job->thread_slots = thread_slots;
    thread_slots = NULL;
#ifdef CSXX_FFI
    job->delegate_slots = delegate_slots;
    delegate_slots = NULL;
#endif
    job->bytes = bytes;
    job->peak = peak;
    job->collections = collections;
    job->reclaimed = reclaimed;
    job->threshold = threshold;
    job->budget = gc_budget;
    job->stress = stress;
    job->due = csxx_gc_due;
    job->task_pressure = task_pressure;
    job->seen_large_result = seen_large_result;
    job->error = csxx_pending;
    running_job = NULL;
    profile = NULL;
    heap = NULL;
    bytes = peak = collections = reclaimed = threshold = task_pressure = gc_budget = 0;
    stress = stats = csxx_gc_due = 0;
    csxx_pending = NULL;
}

static void run_task(Job *job) {
    restore_heap(job);
    Continuation *state = &job->continuation;
    if (state->resume) {
        resume_coroutine(state);
    } else {
#ifdef CSXX_FILES
        if (profile && profile->io_kind) profile->started_ns = profile_now();
#endif
        job->result = job->entry(job->args);
#ifdef CSXX_FILES
        if (profile && profile->io_kind) profile->completed_ns = profile_now();
#endif
    }
    if (!state->resume) {
        if (state->complete) job->result = state->result;
        if (csxx_pending) job->result = 0;
        // Only the result and pending exception cross the heap boundary.
        clear_thread_slots();
        if (job->result_ref) mark((Object *)(uintptr_t)job->result);
        reuse.enabled = 0; // No further allocations in this job.
        job->tail = collect_heap(NULL); // Also roots the pending exception.
    }
    detach_heap(job);
}

// All queue and timer operations hold pool_lock. A worker releases it before
// executing user code, collecting a heap or disposing an abandoned graph.
static struct {
    TaskThread threads[MAX_WORKERS];
    int count, starting, limit, queued, outstanding, stopping, helpers;
    int submitters, parallel_start;
#ifdef CSXX_QUEUE
    int blocked, closing_queues;
#endif
    int max_jobs, queue_timeout_ms;
    Job *head, *tail;
    Job **timers;
    int sleeping, capacity;
    void (*stop_external)(void);
} pool;

static void enqueue(Job *job) {
    if (pool.tail) pool.tail->next = job;
    else pool.head = job;
    pool.tail = job;
    ++pool.queued;
    wake_one(&work);
}

// The earliest monotonic deadline is the root of the timer min-heap.
// Track each slot so cancellation can remove an arbitrary timer in O(log n).
static void place_timer(int index, Job *job) {
    pool.timers[index] = job;
    job->continuation.timer_index = index;
}

static void sift_timer_up(int index, Job *job) {
    while (index) {
        int parent = (index - 1) / 2;
        if (pool.timers[parent]->continuation.deadline <= job->continuation.deadline) break;
        place_timer(index, pool.timers[parent]);
        index = parent;
    }
    place_timer(index, job);
}

#ifdef _WIN32
static void schedule_deadline(void);
#endif

static void add_timer(Job *job) {
    Continuation *timer = &job->continuation;
    CancelState *cancel = timer->cancel;
    if (cancel) {
        // Cancellation may have raced the initial check in Task.Delay.
        // The same lock protects this check, list insertion and removal.
        if (atomic_load_explicit(&cancel->cancelled, memory_order_acquire)) {
            timer->cancel = NULL;
            enqueue(job);
            return;
        }
        timer->timer_next = cancel->timers;
        if (cancel->timers) cancel->timers->continuation.timer_prev = job;
        cancel->timers = job;
    }
    if (pool.sleeping == pool.capacity) {
        int capacity = pool.capacity ? 2 * pool.capacity : 16;
        Job **larger = realloc(pool.timers, (size_t)capacity * sizeof(Job *));
        if (!larger) FAIL("cannot allocate timer queue");
        pool.timers = larger;
        pool.capacity = capacity;
    }
    sift_timer_up(pool.sleeping++, job);
    if (!timer->timer_index) {
#ifdef _WIN32
        schedule_deadline();
#else
        wake_one(&work);
#endif
    }
}

// Expiration and cancellation share a single removal path. Neither runs
// user code. The coroutine checks its token after resuming on a worker.
static void wake_timer(Job *job) {
    Continuation *timer = &job->continuation;
    if (timer->cancel) {
        Job *prev = timer->timer_prev, *next = timer->timer_next;
        if (prev) prev->continuation.timer_next = next;
        else timer->cancel->timers = next;
        if (next) next->continuation.timer_prev = prev;
        timer->timer_prev = timer->timer_next = NULL;
        timer->cancel = NULL;
    }
    int index = timer->timer_index;
    enqueue(job);
    Job *last = pool.timers[--pool.sleeping];
    pool.timers[pool.sleeping] = NULL;
    if (index == pool.sleeping) return;
    if (index && last->continuation.deadline < pool.timers[(index - 1) / 2]->continuation.deadline) {
        sift_timer_up(index, last);
        return;
    }
    for (;;) {
        int child = 2 * index + 1;
        if (child >= pool.sleeping) break;
        if (child + 1 < pool.sleeping &&
            pool.timers[child + 1]->continuation.deadline <
            pool.timers[child]->continuation.deadline) ++child;
        if (last->continuation.deadline <= pool.timers[child]->continuation.deadline) break;
        place_timer(index, pool.timers[child]);
        index = child;
    }
    place_timer(index, last);
}

#ifdef _WIN32
// One lazily allocated timer for the entire min-heap. The waiter touches no
// managed data. No worker blocks on a timer handle and no global timer
// resolution changes. All queue access and timer rearming hold pool_lock.
static struct {
    HANDLE clock, stop, thread;
    int unavailable;
} deadline_waiter;

static void arm_deadline(void) {
    if (!pool.sleeping) {
        CancelWaitableTimer(deadline_waiter.clock);
        return;
    }
    int64_t remaining = pool.timers[0]->continuation.deadline - csxx_timestamp();
    LARGE_INTEGER due;
    due.QuadPart = remaining <= 0 ? -1 : -((remaining + 99) / 100);
    if (!SetWaitableTimer(deadline_waiter.clock, &due, 0, NULL, NULL, FALSE))
        FAIL("cannot arm task timer");
}

static unsigned __stdcall wait_deadlines(void *context) {
    (void)context;
    HANDLE events[] = { deadline_waiter.stop, deadline_waiter.clock };
    for (;;) {
        DWORD result = WaitForMultipleObjects(2, events, FALSE, INFINITE);
        if (result == WAIT_OBJECT_0) return 0;
        if (result != WAIT_OBJECT_0 + 1) FAIL("cannot wait for task timer");
        lock_pool();
        // A concurrent cancellation or an earlier insertion may already
        // have changed the root. Only resume jobs whose deadline has passed.
        int64_t now = csxx_timestamp();
        while (pool.sleeping && pool.timers[0]->continuation.deadline <= now)
            wake_timer(pool.timers[0]);
        arm_deadline();
        unlock_pool();
    }
}

static void schedule_deadline(void) {
    if (!deadline_waiter.thread && !deadline_waiter.unavailable) {
        // CREATE_WAITABLE_TIMER_HIGH_RESOLUTION is not named in older SDKs.
        deadline_waiter.clock = CreateWaitableTimerExW(NULL, NULL, 0x2,
                                                       SYNCHRONIZE | TIMER_MODIFY_STATE);
        if (deadline_waiter.clock) {
            deadline_waiter.stop = CreateEventW(NULL, TRUE, FALSE, NULL);
            if (deadline_waiter.stop)
                deadline_waiter.thread = (HANDLE)_beginthreadex(NULL, 0, wait_deadlines, NULL, 0, NULL);
        }
        if (!deadline_waiter.thread) {
            if (deadline_waiter.stop) CloseHandle(deadline_waiter.stop);
            if (deadline_waiter.clock) CloseHandle(deadline_waiter.clock);
            deadline_waiter.unavailable = 1;
        }
    }
    if (deadline_waiter.thread) arm_deadline();
    else wake_one(&work); // Old hosts keep the condition-variable fallback.
}
#endif

#ifdef CSXX_FILES
static void cancel_queued_files(CancelState *state);
#endif

void csxx_cancel(void *value) {
    CancelState *state = checked_token(value)->state;
    lock_pool();
    atomic_store_explicit(&state->cancelled, 1, memory_order_release);
#ifdef _WIN32
    // Rearming an unrelated root could repeatedly clear a due signal.
    int root_removed = pool.sleeping && pool.timers[0]->continuation.cancel == state;
#endif
    while (state->timers) wake_timer(state->timers);
#ifdef _WIN32
    if (root_removed && deadline_waiter.thread) arm_deadline();
#endif
#ifdef CSXX_FILES
    cancel_queued_files(state);
#endif
#ifdef CSXX_CHANNELS
    cancel_channels(state);
#endif
#ifdef CSXX_QUEUE
    cancel_queue_waits(state);
#endif
#ifdef CSXX_LISTENER
    listener_wake();
#endif
#ifdef CSXX_POSTGRES
    pg_wake();
#endif
    unlock_pool();
}

static void park_job(Job *job) {
    Job *dependency = job->continuation.dependency;
    if (!dependency) {
        add_timer(job);
    } else if (task_ready(dependency)) {
        // The producer finished after the fast-path check and before yield.
        enqueue(job);
    } else {
        // Task handles and their aliases live on a single private heap.
        // Exactly one running caller can await the handle at a time.
        if (dependency->waiter) FAIL("task has multiple concurrent owners");
        dependency->waiter = job;
    }
}

// Publish while holding pool_lock. The release store is our last access.
// The owner can then adopt the graph and free the job without the lock.
static void publish_ready(Job *job) {
    // A parked channel read can own a detached result just like a worker.
    // Publish one hint per large graph before the owner can reclaim it.
    if (job->bytes >= TASK_CHARGE)
        atomic_fetch_add_explicit(&large_result_epoch, 1, memory_order_relaxed);
    if (job->waiter) enqueue(job->waiter);
    if (job->owner_waiting) wake_one(&job->done);
    atomic_store_explicit(&job->ready, 1, memory_order_release);
}

static void finish_job(Job *job) {
    if (job->abandoned) {
        unlock_pool();
        dispose_objects(job->objects);
        free_job(job);
        lock_pool();
    } else {
        if (job->observers) publish_groups(job);
        else publish_ready(job);
    }
    if (pool.helpers) wake_all(&work);
    if (!--pool.outstanding) wake_all(&space);
}

// Run one ready continuation or sleep only until the next timer/event.
// Explicit synchronous waits can enter this loop to avoid pool starvation.
static void dispatch(void) {
    int64_t remaining = 0;
    int local_timers = pool.sleeping != 0;
#ifdef _WIN32
    if (deadline_waiter.thread) local_timers = 0;
#endif
    if (local_timers) {
        int64_t now = csxx_timestamp();
        while (pool.sleeping) {
            remaining = pool.timers[0]->continuation.deadline - now;
            if (remaining > 0) break;
            wake_timer(pool.timers[0]);
        }
    }
    if (!pool.head
#ifdef CSXX_QUEUE
        // A worker that wakes from a synchronous collection wait can
        // overlap its replacement. Do not dispatch extra jobs on top.
        || (pool.count > pool.limit && active_workers >= pool.limit)
#endif
    ) {
        if (pool.sleeping && local_timers) wait_ns(&work, remaining);
        else wait_for(&work);
        return;
    }
    Job *job = pool.head;
    pool.head = job->next;
    if (!pool.head) pool.tail = NULL;
    job->next = NULL;
    --pool.queued;
    ++active_workers;
    unlock_pool();
    run_task(job);
    lock_pool();
    --active_workers;
    if (job->continuation.resume) park_job(job);
    else finish_job(job);
#ifdef CSXX_QUEUE
    if (pool.count > pool.limit && pool.head) wake_one(&work);
#endif
    if (pool.submitters) wake_one(&space);
}

static _Thread_local int wait_depth;

static void wait_for_job(Job *job) {
    if (task_ready(job)) return;
    // Release dead storage before taking the scheduler lock. A worker
    // temporarily lends its thread to other jobs during a synchronous wait.
    if (in_worker || trim_on_wait) trim_reuse(1);
    lock_pool();
    if (in_worker) {
        // Only synchronous Wait() or Result can reach here on a worker.
        // Save its private state before lending this thread to the pool.
        if (++wait_depth > 64) FAIL("too many nested synchronous waits");
        Job *caller = running_job;
        detach_heap(caller);
        --active_workers;
        ++pool.helpers;
        while (!task_ready(job)) dispatch();
        --pool.helpers;
        ++active_workers;
        restore_heap(caller);
        --wait_depth;
    } else if (!task_ready(job)) {
        // Only an owner that actually blocks needs a condition. Already
        // finished tasks, suspended workers and abandoned jobs skip it.
        init_condition(&job->done);
        job->owner_waiting = 1;
        do wait_for(&job->done); while (!task_ready(job));
        drop_condition(&job->done);
    }
    unlock_pool();
}

#ifdef _WIN32
static unsigned __stdcall pool_worker(void *context) {
#else
static void *pool_worker(void *context) {
#endif
    (void)context;
    in_worker = 1;
    lock_pool();
    while (!pool.stopping) dispatch();
    unlock_pool();
    return 0;
}

static int worker_limit(void) {
    return pool_setting("CSXX_WORKERS", MAX_WORKERS, 1, MAX_WORKERS);
}

static int start_worker(TaskThread *thread) {
#ifdef CSXX_TEST_TASKS
    if (deny_worker_start) return 0;
#endif
#ifdef _WIN32
    *thread = (HANDLE)_beginthreadex(NULL, 0, pool_worker, NULL, 0, NULL);
    if (!*thread) return 0;
#else
    if (pthread_create(thread, NULL, pool_worker, NULL)) return 0;
#endif
    return 1;
}

// Called with pool_lock held, including the first guaranteed worker and
// the bounded replacement path for blocking collections.
static int grow_pool(void) {
    if (!start_worker(&pool.threads[pool.count])) return 0;
    ++pool.count;
    return 1;
}

// All counts are bounded by MAX_JOBS. Pending starts consume a slot even
// before pthread_create/_beginthreadex has returned to the parent.
static int can_expand(int count, int starting, int limit, int demand) {
    return count + starting < limit && count + starting < demand;
}

static int expansion_needed(void) {
    return can_expand(pool.count, pool.starting, pool.limit, active_workers + pool.queued);
}

// Called with pool_lock held. A transport completion publishes its private
// response buffer before making the corresponding worker entry runnable.
static void ready_job(Job *job) {
    enqueue(job);
    // Admission already guaranteed one worker. Failure to expand the pool
    // must not orphan an already accepted job or its continuation.
    if (expansion_needed()) grow_pool();
}

// Only ready compute submissions can give up the lock here. I/O publishers
// and BlockingCollection replacements rely on an uninterrupted critical
// section. Once published, the job may finish before this call returns.
static void submit_compute(Job *job) {
    lock_pool();
    if (!pool.parallel_start) {
        ready_job(job);
        unlock_pool();
        return;
    }
    enqueue(job);
    if (!expansion_needed()) {
        unlock_pool();
        return;
    }
    ++pool.starting;
    unlock_pool();
    TaskThread thread;
    int ok = start_worker(&thread);
    lock_pool();
    --pool.starting;
    if (ok) pool.threads[pool.count++] = thread;
    // Expansion failure cannot undo admission. A first worker was
    // guaranteed under the lock before any handle was allocated.
    if (!pool.starting && !pool.outstanding) wake_all(&space);
    unlock_pool();
}

// Reserve a slot before allocating a handle or copying any references.
// A rejected submission owns no resources and has no observable side effects
// beyond argument evaluation. LLVM turns NULL into InvalidOperationException.
static int reserve_job(int deferred) {
    lock_pool();
    if (!pool.limit) {
        pool.limit = worker_limit();
#ifndef CSXX_QUEUE
        pool.parallel_start = pool_setting("CSXX_PARALLEL_START", 1, 0, 1);
#endif
        pool.max_jobs = pool_setting("CSXX_MAX_JOBS", MAX_JOBS, 1, MAX_JOBS);
        pool.queue_timeout_ms = pool_setting("CSXX_QUEUE_TIMEOUT_MS", 5000, 0, 60000);
    }
    int64_t deadline = 0;
    // Only fresh main-thread submissions can block. Never extend the total
    // timeout on unrelated wakeups. A hard-cap rejection is always immediate.
    while (!in_worker && !deferred && active_workers + pool.queued >= MAX_WORKERS + MAX_BACKLOG) {
        if (pool.stopping || pool.outstanding >= pool.max_jobs || !pool.queue_timeout_ms)
            goto rejected;
        int64_t now = task_now();
        if (!deadline) deadline = now + pool.queue_timeout_ms;
        if (now >= deadline) goto rejected;
#ifdef CSXX_TEST_TASKS
        ++blocked_submissions;
#endif
        ++pool.submitters;
        wait_ns(&space, (deadline - now) * 1000000);
        --pool.submitters;
    }
    if (pool.stopping || pool.outstanding >= pool.max_jobs) goto rejected;
    if (!pool.count && !grow_pool()) goto rejected;
    ++pool.outstanding;
    unlock_pool();
    return 1;

rejected:
    unlock_pool();
    return 0;
}

#ifdef CSXX_FILES
static void shutdown_files(void);
#endif

static void shutdown_tasks(void) {
    lock_pool();
#ifdef CSXX_QUEUE
    // A detached task might otherwise wait for a producer that has
    // already returned from Main. Do not park any new waits during drain.
    pool.closing_queues = 1;
    cancel_queue_waits(NULL);
#endif
#ifdef CSXX_POSTGRES
    pg_stop();
#endif
#ifdef CSXX_CHANNELS
    shutdown_channels();
#endif
#ifdef CSXX_LISTENER
    listener_exiting = 1;
    listener_wake();
#endif
    while (pool.outstanding || pool.starting) wait_for(&space);
    pool.stopping = 1;
    wake_all(&work);
    unlock_pool();
#ifdef _WIN32
    if (deadline_waiter.thread) {
        if (!SetEvent(deadline_waiter.stop) ||
            WaitForSingleObject(deadline_waiter.thread, INFINITE) != WAIT_OBJECT_0)
            FAIL("cannot stop task timer");
        CloseHandle(deadline_waiter.thread);
        CloseHandle(deadline_waiter.stop);
        CloseHandle(deadline_waiter.clock);
        memset(&deadline_waiter, 0, sizeof deadline_waiter);
    }
#endif
    if (pool.stop_external) pool.stop_external();
#ifdef CSXX_POSTGRES
    pg_join();
#endif
#ifdef CSXX_LISTENER
    listener_shutdown();
#endif
#ifdef CSXX_FILES
    shutdown_files();
#endif
    for (int i = 0; i < pool.count; ++i) {
        TaskThread thread = pool.threads[i];
#ifdef _WIN32
        if (WaitForSingleObject(thread, INFINITE) != WAIT_OBJECT_0 || !CloseHandle(thread))
            FAIL("cannot join task worker");
#else
        if (pthread_join(thread, NULL)) FAIL("cannot join task worker");
#endif
    }
    pool.count = 0;
#ifdef CSXX_DARWIN_WAITERS
    release_waiters();
#endif
    free(pool.timers);
    pool.timers = NULL;
    pool.capacity = 0;
}

static void *job_allocate(Job *job, size_t size, uint16_t kind) {
    if (size > SIZE_MAX - job->bytes) FAIL("task arguments too large");
    Object *copy = calloc(1, size);
    if (!copy) FAIL("out of memory");
    copy->kind = kind;
    copy->size = size;
    copy->next = job->objects;
    if (!job->objects) job->tail = copy;
    job->objects = copy;
    job->bytes += size;
    if (profile_log) {
        // A channel promise may first acquire a heap at completion, on a
        // thread belonging to a different task or to the scheduler.
        if (!job->profile) job->profile = new_job_profile();
        GcProfile *p = job->profile;
        p->counts.allocated_bytes += size;
        ++p->counts.alloc_count;
        if (job->bytes > job->peak) job->peak = job->bytes;
        if (!p->requested_ns && (job->stress || job->bytes >= min_interval))
            p->requested_ns = profile_now();
    }
    return copy;
}

static uint64_t copy_string(Job *job, const Text *text) {
    if (!text) return 0;
    if (text->object.kind != GC_LITERAL && text->object.kind != GC_STRING)
        FAIL("expected a string task argument");
    Text *copy = job_allocate(job, sizeof(Text) + (size_t)text->bytes + 1, GC_STRING);
    copy->bytes = text->bytes;
    copy->units = text->units;
    memcpy(copy->data, text->data, (size_t)text->bytes);
    return (uint64_t)(uintptr_t)copy;
}

static uint64_t copy_token(Job *job, void *value) {
    if (!value) return 0;
    CancelToken *source = checked_token(value);
    // Preserve aliases if the same token appears in several argument slots.
    for (Object *object = job->objects; object; object = object->next) {
        if (object->kind == GC_TOKEN && ((CancelToken *)object)->state == source->state)
            return (uint64_t)(uintptr_t)object;
    }
    CancelToken *copy = job_allocate(job, sizeof(CancelToken), GC_TOKEN);
    copy->object.identity = source->object.identity;
    copy->class_tag = source->class_tag;
    copy->state = source->state;
    atomic_fetch_add_explicit(&copy->state->references, 1, memory_order_relaxed);
    return (uint64_t)(uintptr_t)copy;
}

// A shared capture contains no managed references. Every participating
// heap owns a normal, individually traced wrapper. The job packet retains
// its state before publication, so collection never has to wait on a worker.
typedef struct {
    atomic_size_t owners;
    atomic_bool busy;
    _Alignas(8) unsigned char scalar[8];
    char *text;
    int32_t bytes;
} SharedState;

typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    SharedState *state;
} SharedCell;

_Static_assert(offsetof(SharedCell, state) == offsetof(Instance, data), "capture ABI mismatch");

#ifdef CSXX_TEST_TASKS
static atomic_size_t live_cells;
#endif

static SharedState *cell_state(void *value) {
    SharedCell *cell = value;
    if (!cell || cell->object.kind != GC_SHARED) FAIL("expected a shared capture");
    return cell->state;
}

void *csxx_shared_new(uint64_t tag) {
    SharedCell *cell = allocate(sizeof(SharedCell), GC_SHARED);
    cell->class_tag = tag;
    cell->state = calloc(1, sizeof(SharedState));
    if (!cell->state) FAIL("out of memory");
    atomic_init(&cell->state->owners, 1);
    atomic_init(&cell->state->busy, 0);
#ifdef CSXX_TEST_TASKS
    atomic_fetch_add(&live_cells, 1);
#endif
    return cell;
}

static void release_shared(Object *object) {
    SharedState *state = cell_state(object);
    if (atomic_fetch_sub_explicit(&state->owners, 1, memory_order_acq_rel) == 1) {
        free(state->text);
        free(state);
#ifdef CSXX_TEST_TASKS
        atomic_fetch_sub(&live_cells, 1);
#endif
    }
}

void *csxx_shared_slot(void *value) {
    // LLVM emits naturally aligned atomic loads, stores and Interlocked
    // instructions of the exact source width at this address.
    return cell_state(value)->scalar;
}

void *csxx_shared_read_text(void *value) {
    SharedState *state = cell_state(value);
    while (atomic_exchange_explicit(&state->busy, 1, memory_order_acquire)) {}
    // csxx_string allocates but never runs the collector or user code.
    void *copy = state->text ? csxx_string(state->text, state->bytes) : NULL;
    atomic_store_explicit(&state->busy, 0, memory_order_release);
    return copy;
}

void csxx_shared_write_text(void *value, void *text) {
    SharedState *state = cell_state(value);
    const Text *source = text;
    char *copy = NULL;
    if (source) {
        copy = malloc((size_t)source->bytes + 1);
        if (!copy) FAIL("out of memory");
        memcpy(copy, source->data, (size_t)source->bytes + 1);
    }
    while (atomic_exchange_explicit(&state->busy, 1, memory_order_acquire)) {}
    char *old = state->text;
    state->text = copy;
    state->bytes = source ? source->bytes : 0;
    atomic_store_explicit(&state->busy, 0, memory_order_release);
    free(old);
}

#ifdef CSXX_QUEUE
static uint64_t copy_queue(Job *job, void *value);
#endif

#ifdef CSXX_NATIVE_TRANSFERS
// Pack only direct native worker arguments and results. The boxed
// generation owns its cleanup until a worker or a typed waiter takes it.
uint64_t csxx_worker_transfer(uint64_t bits, int32_t kind, int32_t returning) {
    if (returning && csxx_pending) return 0;
    if (!take_native_input(bits, kind)) return 0;
    own_native_result(bits, kind);
    return bits;
}

static void reject_native_inputs(int32_t argc, const uint64_t *args, uint64_t shared) {
    for (int32_t i = 0; i < argc; ++i) {
        if (!(shared & (UINT64_C(1) << i)) || !args[i]) continue;
        Instance *box = (Instance *)(uintptr_t)args[i];
        if (box->object.kind != GC_NATIVE_TRANSFER) continue;
        release_native_payload((int)box->class_tag, box->data);
        box->object.kind = GC_NATIVE_CLAIMED;
    }
}
#endif

static uint64_t copy_shared(Job *job, void *value) {
    if (!value) return 0;
    Object *object = value;
    if (object->kind == GC_LITERAL || object->kind == GC_STRING)
        return copy_string(job, (const Text *)value);
    if (object->kind == GC_TOKEN)
        return copy_token(job, value);
#ifdef CSXX_QUEUE
    if (object->kind == GC_QUEUE) return copy_queue(job, value);
#endif
#ifdef CSXX_NATIVE_TRANSFERS
    if (object->kind == GC_NATIVE_TRANSFER) {
        Instance *source = value;
        Instance *copy = job_allocate(job, object->size, GC_INSTANCE);
        memcpy(copy->data, source->data, sizeof(int64_t) * 2);
        source->object.kind = GC_NATIVE_CLAIMED;
        return (uintptr_t)copy;
    }
#endif
    if (object->kind == GC_INSTANCE) {
        Instance *source = value;
        if (object->identity) {
            for (Object *p = job->objects; p; p = p->next) {
                if (p->kind == GC_INSTANCE && p->identity == object->identity &&
                    ((Instance *)p)->class_tag == source->class_tag && p->size == object->size)
                    return (uint64_t)(uintptr_t)p;
            }
        }
        Instance *copy = job_allocate(job, object->size, GC_INSTANCE);
        copy->object.identity = object->identity ? object->identity : identity_hash();
        object->identity = copy->object.identity;
        copy->class_tag = source->class_tag;
        copy->layout = source->layout;
        size_t payload = object->size - sizeof(Instance);
        if (payload) memcpy(copy->data, source->data, payload);
        if (source->layout) {
            int64_t refs = source->layout[0];
            for (int64_t k = 1; k <= refs; ++k) {
                size_t at = (size_t)source->layout[k];
                void *child = NULL;
                memcpy(&child, source->data + at, sizeof child);
                void *cloned = (void *)(uintptr_t)copy_shared(job, child);
                memcpy(copy->data + at, &cloned, sizeof cloned);
            }
        }
        return (uint64_t)(uintptr_t)copy;
    }
    if (object->kind == GC_ARRAY) {
        Array *source = value;
        if (source->layout) {
            if (source->rank != 1) FAIL("expected a 1D reference array");
            size_t payload = (size_t)source->length * (size_t)source->stride;
            Array *copy = job_allocate(job, sizeof(Array) + payload, GC_ARRAY);
            copy->object.identity = source->object.identity;
            copy->length = source->length;
            copy->stride = source->stride;
            copy->columns = source->columns;
            copy->rank = source->rank;
            copy->layout = source->layout;
            atomic_init(&copy->owners, 1);
            if (payload) memcpy(copy->data, array_storage(source)->data, payload);
            for (int32_t idx = 0; idx < source->length; ++idx) {
                for (int64_t k = 1; k <= source->layout[0]; ++k) {
                    size_t at = (size_t)idx * (size_t)source->stride + (size_t)source->layout[k];
                    void *elem = NULL;
                    memcpy(&elem, copy->data + at, sizeof elem);
                    void *cloned = (void *)(uintptr_t)copy_shared(job, elem);
                    memcpy(copy->data + at, &cloned, sizeof cloned);
                }
            }
            return (uint64_t)(uintptr_t)copy;
        }
        Array *copy = job_allocate(job, sizeof(Array), GC_ARRAY);
        copy->object.identity = source->object.identity;
        copy->length = source->length;
        copy->stride = source->stride;
        // Pooled vector state is atomic and only lives on the backing array.
        if (source->rank == 2) copy->rows = source->rows;
        copy->columns = source->columns;
        copy->rank = source->rank;
        Array *storage = array_storage(source);
        atomic_fetch_add_explicit(&storage->owners, 1, memory_order_relaxed);
        copy->storage = storage;
        return (uint64_t)(uintptr_t)copy;
    }
    SharedState *state = cell_state(value);
    SharedCell *copy = job_allocate(job, sizeof(SharedCell), GC_SHARED);
    copy->class_tag = ((SharedCell *)value)->class_tag;
    copy->state = state;
    atomic_fetch_add_explicit(&state->owners, 1, memory_order_relaxed);
    return (uint64_t)(uintptr_t)copy;
}

// Native allocations can outgrow their managed handles on a large heap.
// Only request a poll here. The caller may still hold the scheduler lock.
static void charge_task_bytes(size_t amount) {
    if (amount >= min_interval - task_pressure) request_gc();
    else task_pressure += amount;
}

// Charge at least 64 KiB per launch, plus copied inputs, before the
// job becomes visible to a worker. Batch small launches without delaying
// a normal allocation poll, stress GC or a large unobserved result.
static void charge_launch(Job *job) {
    job->seen_large_result = atomic_load_explicit(&large_result_epoch, memory_order_relaxed);
    if (job->bytes >= min_interval || job->seen_large_result != seen_large_result) {
        request_gc();
    } else charge_task_bytes(TASK_CHARGE + job->bytes);
}

static void *start_job(TaskEntry entry, int32_t argc, const uint64_t *args,
                       uint64_t text_mask, uint64_t token_mask, uint64_t shared_mask,
                       int32_t result_ref, int io) {
    if (!entry || argc < 0 || argc > MAX_TASK_ARGS || (argc && !args) ||
        (text_mask & token_mask) || (shared_mask & (text_mask | token_mask)) ||
        (argc < MAX_TASK_ARGS && ((text_mask | token_mask | shared_mask) >> argc)))
        FAIL("invalid task arguments");
    if (csxx_pending || !reserve_job(io)) {
#ifdef CSXX_NATIVE_TRANSFERS
        reject_native_inputs(argc, args, shared_mask);
#endif
        return NULL;
    }
    Task *task = allocate(sizeof(Task), GC_TASK);
    Job *job = calloc(1, sizeof(Job) + (size_t)argc * sizeof(uint64_t));
    if (!job) FAIL("out of memory");
#ifdef CSXX_TEST_TASKS
    atomic_fetch_add(&live_jobs, 1);
#endif
    task->job = job;
    job->entry = entry;
    if (profile) job->profile = new_job_profile();
    job->stress = stress;
    job->result_ref = result_ref;
    atomic_init(&job->ready, 0);
    for (int32_t i = 0; i < argc; ++i) {
        uint64_t bit = UINT64_C(1) << i;
        if (text_mask & bit)
            job->args[i] = copy_string(job, (const Text *)(uintptr_t)args[i]);
        else if (token_mask & bit)
            job->args[i] = copy_token(job, (void *)(uintptr_t)args[i]);
        else if (shared_mask & bit)
            job->args[i] = copy_shared(job, (void *)(uintptr_t)args[i]);
        else
            job->args[i] = args[i];
    }
#ifdef _WIN32
    init_streams();
#endif
    job->peak = job->bytes;
    job->budget = job->threshold = task_array_budget(min_interval, task_array_limit, pause_target_ns);
    job->due = stress || job->bytes >= job->threshold;
    if (job->profile && job->due && !job->profile->requested_ns)
        job->profile->requested_ns = profile_now();
    charge_launch(job);
    // Deferred jobs stay private until the HTTP loop publishes completion.
    if (!io) submit_compute(job);
    return task;
}

void *csxx_task_start_tokens(TaskEntry entry, int32_t argc, const uint64_t *args,
                             uint64_t text_mask, uint64_t token_mask, int32_t result_ref) {
    return start_job(entry, argc, args, text_mask, token_mask, 0, result_ref, 0);
}

void *csxx_task_start_shared(TaskEntry entry, int32_t argc, const uint64_t *args,
                             uint64_t text_mask, uint64_t token_mask,
                             uint64_t shared_mask, int32_t result_ref) {
    return start_job(entry, argc, args, text_mask, token_mask, shared_mask, result_ref, 0);
}

void *csxx_task_start(TaskEntry entry, int32_t argc, const uint64_t *args,
                      uint64_t text_mask, int32_t result_ref) {
    return csxx_task_start_tokens(entry, argc, args, text_mask, 0, result_ref);
}

static Task *checked_task(void *value) {
    Task *task = value;
    if (!task || task->object.kind != GC_TASK) FAIL("expected a task");
    return task;
}

void *csxx_task_completed(void) {
    return allocate(sizeof(Task), GC_TASK);
}

// An inline async failure already belongs to the caller's heap. Retain it
// through the same GC edge as a joined worker fault, without enqueueing work.
void *csxx_task_faulted(void *error) {
    Task *task = csxx_task_completed();
    task->error = error;
    return task;
}

int32_t csxx_task_ready(void *value) {
    return task_ready(checked_task(value)->job);
}

uint64_t csxx_task_wait(void *value) {
    Task *task = checked_task(value);
    if (task->group) resolve_group(task);
    else heap = join_task(task, heap, 1);
    if (task->error) csxx_pending = task->error;
#ifdef CSXX_LISTENER
    else if (task->listener_trace) listener_deliver(&task->listener_trace, "wait");
#endif
    return task->result;
}

// Only a typed read takes ownership. Waiting for completion, checking
// readiness or observing a WhenAny winner must leave it available. The
// owner's heap serializes joins. These two-word boxes have no GC edges.
uint64_t csxx_task_take_native(void *value) {
    uint64_t bits = csxx_task_wait(value);
    if (!bits || csxx_pending) return 0;
    Instance *box = (Instance *)(uintptr_t)bits;
    if (box->object.kind == GC_NATIVE_CLAIMED) {
        runtime_fault(FAULT_DISPOSED, "Native task result has already been taken");
        return 0;
    }
    // A channel's unclaimed result must no longer be disposed by GC.
    box->object.kind = GC_NATIVE_CLAIMED;
    box->class_tag = 0;
    return bits;
}

void csxx_sleep(int32_t ms) {
    if (ms < 0) FAIL("negative sleep duration");
#ifdef _WIN32
    Sleep((DWORD)ms);
#else
    struct timespec duration = {ms / 1000, (ms % 1000) * 1000000L};
    while (nanosleep(&duration, &duration))
        if (errno != EINTR) FAIL("sleep failed");
#endif
}
