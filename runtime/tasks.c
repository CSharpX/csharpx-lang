// Appended to csxx.c for programs that use native tasks. The managed handle
// belongs exclusively to the caller. Workers receive a separate native job,
// never a pointer into a live caller's heap or root frames.
#ifdef _WIN32
#include <process.h>
typedef HANDLE TaskThread;
#else
typedef pthread_t TaskThread;
#endif

enum { MAX_WORKERS = 128, MAX_TASK_ARGS = 64 };
static atomic_int active_workers;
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

typedef struct {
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
    TaskThread thread;
    Job *job; // NULL once joined. Only the owner reads or writes the cache.
    int result_ref;
    uint64_t result;
    void *error;
} Task;

// Moving only a root would leave its children in the wrong heap. Join before
// touching any job output, then splice the entire graph into the owner's heap
// or into a private disposal list if the task was never awaited.
static Object *join_task(Task *task, Object *next, int keep) {
    Job *job = task->job;
    if (!job) return next;
#ifdef _WIN32
    if (WaitForSingleObject(task->thread, INFINITE) != WAIT_OBJECT_0 ||
        !CloseHandle(task->thread))
        FAIL("cannot join task");
#else
    if (pthread_join(task->thread, NULL)) FAIL("cannot join task");
#endif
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
    return next;
}

static Object *discard_task(Object *object, Object *next) {
    return join_task((Task *)object, next, 0);
}

static int task_ready(const Job *job) {
    return !job || atomic_load_explicit(&job->ready, memory_order_acquire);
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

#ifdef _WIN32
static unsigned __stdcall run_task(void *context) {
#else
static void *run_task(void *context) {
#endif
    Job *job = context;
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
    atomic_fetch_sub(&active_workers, 1);
    atomic_store_explicit(&job->ready, 1, memory_order_release);
    return 0;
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
    if (atomic_fetch_add(&active_workers, 1) >= MAX_WORKERS)
        FAIL("too many active tasks (limit 128)");
    Task *task = allocate(sizeof(Task), GC_TASK);
    Job *job = calloc(1, sizeof(Job) + (size_t)argc * sizeof(uint64_t));
    if (!job) FAIL("out of memory");
    task->job = job;
    job->entry = entry;
    job->stress = stress;
    job->result_ref = result_ref;
    atomic_init(&job->ready, 0);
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
    task->thread = (HANDLE)_beginthreadex(NULL, 0, run_task, job, 0, NULL);
    if (!task->thread) FAIL("cannot start task");
#else
    if (pthread_create(&task->thread, NULL, run_task, job)) FAIL("cannot start task");
#endif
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
