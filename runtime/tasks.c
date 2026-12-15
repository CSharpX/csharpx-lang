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

static int wait_for_space(void) {
    if (SleepConditionVariableSRW(&space, &pool_lock, 5000, 0)) return 1;
    if (GetLastError() == ERROR_TIMEOUT) return 0;
    FAIL("cannot wait for task capacity");
}
#else
typedef pthread_t TaskThread;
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

static int wait_for_space(void) {
    struct timespec deadline;
    if (clock_gettime(CLOCK_REALTIME, &deadline)) FAIL("cannot read clock");
    deadline.tv_sec += 5;
    int status = pthread_cond_timedwait(&space, &pool_lock, &deadline);
    if (status == ETIMEDOUT) return 0;
    if (status) FAIL("cannot wait for task capacity");
    return 1;
}
#endif

enum { MAX_WORKERS = 128, MAX_BACKLOG = 128, MAX_TASK_ARGS = 64 };
static atomic_int active_workers;
static _Thread_local int in_worker;
typedef uint64_t (*TaskEntry)(const uint64_t *);

// Cancellation shares only these atomics. Each managed wrapper owns one
// reference, retained before launch and released by its own collector.
// The native state never contains a managed reference or a stack address.
typedef struct {
    atomic_size_t references;
    atomic_int cancelled;
} CancelState;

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
#endif

void *csxx_cancel_new(uint64_t class_tag) {
    CancelToken *token = allocate(sizeof(CancelToken), GC_TOKEN);
    token->class_tag = class_tag;
    token->state = malloc(sizeof(CancelState));
    if (!token->state) FAIL("out of memory");
    atomic_init(&token->state->references, 1);
    atomic_init(&token->state->cancelled, 0);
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

void csxx_cancel(void *value) {
    CancelState *state = checked_token(value)->state;
    atomic_store_explicit(&state->cancelled, 1, memory_order_release);
}

int32_t csxx_cancelled(void *value) {
    CancelState *state = checked_token(value)->state;
    return atomic_load_explicit(&state->cancelled, memory_order_acquire);
}

static void release_token(Object *object) {
    CancelState *state = ((CancelToken *)object)->state;
    if (atomic_fetch_sub_explicit(&state->references, 1, memory_order_acq_rel) == 1) {
#ifdef CSXX_TEST_TASKS
        atomic_fetch_sub(&live_cancel_states, 1);
#endif
        free(state);
    }
}

typedef struct Job {
    struct Job *next;
    TaskCondition done;
    TaskEntry entry;
    atomic_int ready;
    int stress, result_ref;
    // These fields hold the private input heap before launch, and the live
    // result graph after the worker's final collection.
    Object *objects, *tail;
    size_t bytes;
    uint64_t result;
    void *error;
    uint64_t args[];
} Job;

typedef struct {
    Object object;
    Job *job; // NULL once joined. Only the owner reads or writes the cache.
    int result_ref;
    uint64_t result;
    void *error;
} Task;

static int task_ready(const Job *job) {
    return !job || atomic_load_explicit(&job->ready, memory_order_acquire);
}

// Moving only a root would leave its children in the wrong heap. Join before
// touching any job output, then splice the entire graph into the owner's heap
// or into a private disposal list if the task was never awaited.
static Object *join_task(Task *task, Object *next, int keep) {
    Job *job = task->job;
    if (!job) return next;
    if (!task_ready(job)) {
        lock_pool();
        while (!task_ready(job)) wait_for(&job->done);
        unlock_pool();
    }
    drop_condition(&job->done);
    if (job->tail) {
        job->tail->next = next;
        next = job->objects;
    }
    if (keep) {
        if (job->bytes > SIZE_MAX - bytes) FAIL("task result too large");
        bytes += job->bytes;
        if (bytes > peak) peak = bytes;
        if (stress || bytes >= threshold) csxx_gc_due = 1;
        task->result_ref = job->result_ref;
        task->result = job->result;
        task->error = job->error;
    }
    task->job = NULL;
    free(job);
#ifdef CSXX_TEST_TASKS
    atomic_fetch_sub(&live_jobs, 1);
#endif
    return next;
}

static Object *discard_task(Object *object, Object *next) {
    return join_task((Task *)object, next, 0);
}

static void mark_task(Object *object) {
    Task *task = (Task *)object;
    // A retained handle can outlive its worker indefinitely. Reap completed
    // workers before the sweep and trace their cache without raising errors
    // until an explicit wait. A running worker still owns its entire graph.
    if (!task_ready(task->job)) return;
    heap = join_task(task, heap, 1);
    mark(task->error);
    if (task->result_ref) mark((Object *)(uintptr_t)task->result);
}

static void run_task(Job *job) {
    // Set up a fresh TLS heap without registering a process exit handler.
    heap = job->objects;
    bytes = peak = job->bytes;
    threshold = min_interval;
    stress = job->stress;
    csxx_gc_due = stress || bytes >= threshold;

    job->result = job->entry(job->args);
    if (csxx_pending) job->result = 0;
    if (job->result_ref) mark((Object *)(uintptr_t)job->result);
    csxx_gc_collect(NULL); // Also roots the pending exception.
    job->error = csxx_pending;
    job->objects = heap;
    job->bytes = bytes;
    for (Object *object = heap; object; object = object->next) job->tail = object;

    // A worker can run unrelated jobs. Detach the surviving graph and clear
    // every thread-local GC and exception slot before publishing completion.
    heap = pending = NULL;
    bytes = peak = collections = reclaimed = threshold = 0;
    stress = stats = csxx_gc_due = 0;
    csxx_pending = NULL;
}

// All queue operations hold pool_lock. A worker releases it before executing
// user code, collecting a heap or waiting on another task.
static struct {
    TaskThread threads[MAX_WORKERS];
    int count, queued, stopping;
    Job *head, *tail;
} pool;

#ifdef _WIN32
static unsigned __stdcall pool_worker(void *context) {
#else
static void *pool_worker(void *context) {
#endif
    (void)context;
    in_worker = 1;
    lock_pool();
    for (;;) {
        while (!pool.head && !pool.stopping) wait_for(&work);
        if (!pool.head) break;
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
        if (pool.queued >= MAX_BACKLOG) wake_one(&space);
        // Signal while holding the lock. The release store must be our last
        // access to the job. Its owner can immediately observe it and free it.
        wake_one(&job->done);
        atomic_store_explicit(&job->ready, 1, memory_order_release);
    }
    unlock_pool();
    return 0;
}

static void schedule(Job *job) {
    lock_pool();
    if (pool.stopping) FAIL("cannot submit a task after shutdown");
    // Every nested submission must have a runnable thread. Queuing children
    // behind a full pool of parents waiting for them would deadlock.
    if (in_worker && active_workers + pool.queued >= MAX_WORKERS)
        FAIL("too many active tasks (limit 128)");
    while (active_workers + pool.queued >= MAX_WORKERS + MAX_BACKLOG) {
#ifdef CSXX_TEST_TASKS
        ++blocked_submissions;
#endif
        if (!wait_for_space() && active_workers + pool.queued >= MAX_WORKERS + MAX_BACKLOG)
            FAIL("task queue remained full for 5 seconds");
    }
    if (pool.tail) pool.tail->next = job;
    else pool.head = job;
    pool.tail = job;
    ++pool.queued;

    // Grow lazily so a sequence of short, awaited calls uses one thread.
    if (pool.count < MAX_WORKERS && pool.count < active_workers + pool.queued) {
        TaskThread *thread = &pool.threads[pool.count++];
#ifdef _WIN32
        *thread = (HANDLE)_beginthreadex(NULL, 0, pool_worker, NULL, 0, NULL);
        if (!*thread) FAIL("cannot start task");
#else
        if (pthread_create(thread, NULL, pool_worker, NULL)) FAIL("cannot start task");
#endif
    } else {
        wake_one(&work);
    }
    unlock_pool();
}

static void shutdown_tasks(void) {
    // All handles and their descendants have been drained by release_heap.
    lock_pool();
    pool.stopping = 1;
    wake_all(&work);
    unlock_pool();
    for (int i = 0; i < pool.count; ++i) {
#ifdef _WIN32
        if (WaitForSingleObject(pool.threads[i], INFINITE) != WAIT_OBJECT_0 ||
            !CloseHandle(pool.threads[i]))
            FAIL("cannot join task worker");
#else
        if (pthread_join(pool.threads[i], NULL)) FAIL("cannot join task worker");
#endif
    }
    pool.count = 0;
}

static void *job_allocate(Job *job, size_t size, uint16_t kind) {
    if (size > SIZE_MAX - job->bytes) FAIL("task arguments too large");
    Object *copy = calloc(1, size);
    if (!copy) FAIL("out of memory");
    copy->kind = kind;
    copy->size = size;
    copy->next = job->objects;
    job->objects = copy;
    job->bytes += size;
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

void *csxx_task_start_tokens(TaskEntry entry, int32_t argc, const uint64_t *args,
                             uint64_t text_mask, uint64_t token_mask, int32_t result_ref) {
    if (!entry || argc < 0 || argc > MAX_TASK_ARGS || (argc && !args) ||
        (text_mask & token_mask) ||
        (argc < MAX_TASK_ARGS && ((text_mask | token_mask) >> argc)))
        FAIL("invalid task arguments");
    Task *task = allocate(sizeof(Task), GC_TASK);
    Job *job = calloc(1, sizeof(Job) + (size_t)argc * sizeof(uint64_t));
    if (!job) FAIL("out of memory");
#ifdef CSXX_TEST_TASKS
    atomic_fetch_add(&live_jobs, 1);
#endif
    task->job = job;
    job->entry = entry;
    job->stress = stress;
    job->result_ref = result_ref;
    atomic_init(&job->ready, 0);
    init_condition(&job->done);
    for (int32_t i = 0; i < argc; ++i) {
        uint64_t bit = UINT64_C(1) << i;
        if (text_mask & bit)
            job->args[i] = copy_string(job, (const Text *)(uintptr_t)args[i]);
        else if (token_mask & bit)
            job->args[i] = copy_token(job, (void *)(uintptr_t)args[i]);
        else
            job->args[i] = args[i];
    }
#ifdef _WIN32
    init_streams();
#endif
    schedule(job);
    // The handle is small but an abandoned job may retain an entire heap.
    // Ask for collection at the next compiler-inserted safepoint.
    csxx_gc_due = 1;
    return task;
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

int32_t csxx_task_ready(void *value) {
    return task_ready(checked_task(value)->job);
}

uint64_t csxx_task_wait(void *value) {
    Task *task = checked_task(value);
    heap = join_task(task, heap, 1);
    if (task->error) csxx_pending = task->error;
    return task->result;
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
