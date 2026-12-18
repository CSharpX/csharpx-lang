// Appended after queue.c. No channel operation holds a queue mutex. The pool
// lock serializes admission, cancellation, list changes and task publication.
// A parked operation owns only native state and a synthetic Job, like WhenAny.
// There is no polling, thread per waiter or pointer into a foreign GC heap.
enum { CHANNEL_READ, CHANNEL_WRITE, CHANNEL_READABLE, CHANNEL_WRITABLE, CHANNEL_DONE, CHANNEL_OPS };
enum { CHANNEL_OK, CHANNEL_CANCELLED, CHANNEL_CLOSED };

typedef struct ChannelWait ChannelWait;
typedef struct {
    ChannelWait *first, *last;
} ChannelList;

struct ChannelWait {
    struct ChannelState *state;
    ChannelList *list;
    ChannelWait *prev, *next;
    ChannelWait *cancel_next, **cancel_link;
    CancelState *cancel;
    Job *job;
    uint64_t bits, cancelled_tag, closed_tag;
    int text;
};

typedef struct ChannelState {
    ChannelList waiters[CHANNEL_OPS];
    int pending;
    struct ChannelState *next, **link;
} ChannelState;

static ChannelState *channels;
static int channels_exiting;

void csxx_channel_init(void *value, int32_t capacity) {
    QueueState *q = queue_state(value);
    ChannelState *state = calloc(1, sizeof *state);
    if (!state) FAIL("out of memory");
    q->capacity = capacity;
    q->channel = state;
    lock_pool();
    state->link = &channels;
    state->next = channels;
    if (channels) channels->link = &state->next;
    channels = state;
    unlock_pool();
}

// A channel has two immutable endpoint references. Each endpoint is an
// ordinary GC_QUEUE wrapper. Only their native state is shared.
void csxx_channel_bind(void *value, void *reader) {
    QueueHandle *writer = value;
    QueueState *q = queue_state(reader);
    release_queue(&writer->object);
    writer->state = q;
    atomic_fetch_add_explicit(&q->owners, 1, memory_order_relaxed);
}

static uint64_t copy_channel(Job *job, Instance *source) {
    if (source->object.size != sizeof(Instance) + 2 * sizeof(void *) ||
        source->layout[1] != 0 || source->layout[2] != sizeof(void *))
        FAIL("invalid channel layout");
    Instance *copy = job_allocate(job, source->object.size, GC_INSTANCE);
    copy->object.identity = source->object.identity;
    copy->class_tag = source->class_tag;
    copy->layout = source->layout;
    for (size_t at = 0; at < 2 * sizeof(void *); at += sizeof(void *)) {
        void *endpoint;
        memcpy(&endpoint, source->data + at, sizeof endpoint);
        void *local = (void *)(uintptr_t)copy_queue(job, endpoint);
        memcpy(copy->data + at, &local, sizeof local);
    }
    return (uint64_t)(uintptr_t)copy;
}

int32_t csxx_channel_equal(void *a, void *b) {
    if (a == b) return 1;
    if (!a || !b) return 0;
    void *left, *right;
    memcpy(&left, ((Instance *)a)->data, sizeof left);
    memcpy(&right, ((Instance *)b)->data, sizeof right);
    return csxx_queue_equal(left, right);
}

static int32_t channel_count(QueueState *q) {
    lock_pool();
    int32_t count = q->count;
    unlock_pool();
    return count;
}

static const char *channel_message(int error) {
    return error == CHANNEL_CLOSED ? "The channel has been closed." : "The operation was canceled.";
}

// Completion never switches the current thread's heap or exception state.
// On success a string is copied directly into the reader's private result
// graph. On failure dispose a blocked writer's unpublished payload.
static void channel_finish(ChannelWait *node, uint64_t result, int error) {
    --node->state->pending;
    ChannelList *list = node->list;
    if (node->prev) node->prev->next = node->next;
    else list->first = node->next;
    if (node->next) node->next->prev = node->prev;
    else list->last = node->prev;
    if (node->cancel) {
        *node->cancel_link = node->cancel_next;
        if (node->cancel_next) node->cancel_next->cancel_link = node->cancel_link;
        release_cancel_state(node->cancel);
    }
    Job *job = node->job;
    job->channel_watch = NULL;
    if (error && node->text) free((void *)(uintptr_t)node->bits);
    if (job->abandoned) {
        // No heap is attached to a promise before completion.
        free_job(job);
        free(node);
        return;
    }
    if (error) {
        const char *message = channel_message(error);
        size_t length = strlen(message);
        Text *text = job_allocate(job, sizeof(Text) + length + 1, GC_STRING);
        text->bytes = text->units = (int32_t)length;
        memcpy(text->data, message, length);
        Instance *failure = job_allocate(job, sizeof(Instance) + sizeof text, GC_INSTANCE);
        failure->layout = fault_layout;
        failure->class_tag = error == CHANNEL_CLOSED ? node->closed_tag : node->cancelled_tag;
        memcpy(failure->data, &text, sizeof text);
        job->error = failure;
        job->tail = &text->object;
    } else if (job->result_ref) {
        job->result = copy_string(job, (const Text *)(uintptr_t)result);
        job->tail = job->objects;
    } else {
        job->result = result;
    }
    free(node);
    if (job->observers) publish_groups(job);
    else publish_ready(job);
    // A synchronous Wait on a worker dispatches work until its job is ready.
    if (pool.helpers) wake_all(&work);
}

static void channel_notify(ChannelList *list, uint64_t ready, int error) {
    while (list->first) channel_finish(list->first, ready, error);
}

// Unlike reads and writes, observations have no side effects. Unlink
// unreachable watches immediately, even if the peer never makes progress.
static void discard_channel_watch(Job *job) {
    channel_finish(job->channel_watch, 0, CHANNEL_OK);
}

static void cancel_channels(CancelState *state) {
    while (state->channels) channel_finish(state->channels, 0, CHANNEL_CANCELLED);
}

static void channel_close_waiters(ChannelState *state, int drained) {
    ChannelList *waiters = state->waiters;
    channel_notify(&waiters[CHANNEL_READ], 0, CHANNEL_CLOSED);
    channel_notify(&waiters[CHANNEL_WRITE], 0, CHANNEL_CLOSED);
    channel_notify(&waiters[CHANNEL_READABLE], 0, CHANNEL_OK);
    channel_notify(&waiters[CHANNEL_WRITABLE], 0, CHANNEL_OK);
    if (drained) channel_notify(&waiters[CHANNEL_DONE], 0, CHANNEL_OK);
}

int32_t csxx_channel_complete(void *value) {
    QueueState *q = queue_state(value);
    lock_pool();
    int first = !q->closed;
    q->closed = 1;
    if (first) channel_close_waiters(q->channel, !q->count);
    unlock_pool();
    return first;
}

// The last endpoint can disappear before its pending Task. Settle the
// promise in that case. Detached workers may also be waiting at exit.
static void release_channel(QueueState *q) {
    ChannelState *state = q->channel;
    lock_pool();
    *state->link = state->next;
    if (state->next) state->next->link = state->link;
    channel_close_waiters(state, 1);
    unlock_pool();
    free(state);
}

static void shutdown_channels(void) {
    channels_exiting = 1;
    for (ChannelState *state = channels; state; state = state->next)
        channel_close_waiters(state, 1);
}

static int channel_write_locked(QueueState *q, uint64_t bits, int32_t text) {
    if (q->closed) return 0;
    ChannelList *waiters = q->channel->waiters;
    if (waiters[CHANNEL_READ].first) {
        // A suspended reader already owns this value. A readiness waiter
        // should wake only when an item is actually available in the queue.
        channel_finish(waiters[CHANNEL_READ].first, bits, CHANNEL_OK);
    } else {
        if (q->count == q->capacity) return 0;
        queue_append(q, queue_encode(bits, text), text);
        channel_notify(&waiters[CHANNEL_READABLE], 1, CHANNEL_OK);
    }
    return 1;
}

// Under pool_lock transfer the owned native payload together with its type.
// The reader can allocate on its own heap after releasing the scheduler.
// A peek only borrows the payload and must finish copying before unlocking.
static int channel_read_locked(QueueState *q, int32_t remove, uint64_t *result, int *text) {
    if (!q->count) {
        // A zero-capacity channel has no buffered items. A pending writer
        // can be observed with TryPeek, but completes only on actual receipt.
        ChannelWait *writer = q->channel->waiters[CHANNEL_WRITE].first;
        if (!q->capacity && writer) {
            *result = writer->bits;
            *text = writer->text;
            if (remove) channel_finish(writer, 0, CHANNEL_OK);
            return 1;
        }
        *result = 0;
        return 0;
    }
    *result = queue_take(q, remove);
    *text = q->text;
    if (remove) {
        ChannelList *waiters = q->channel->waiters;
        ChannelWait *writer = waiters[CHANNEL_WRITE].first;
        if (writer) {
            // A queued writer gets the slot before a competing TryWrite.
            queue_append(q, writer->bits, writer->text);
            channel_finish(writer, 0, CHANNEL_OK);
        } else if (q->closed && !q->count) {
            channel_notify(&waiters[CHANNEL_DONE], 0, CHANNEL_OK);
        } else {
            channel_notify(&waiters[CHANNEL_WRITABLE], 1, CHANNEL_OK);
        }
    }
    return 1;
}

static int32_t channel_push(QueueState *q, uint64_t bits, int32_t text) {
    lock_pool();
    int success = channel_write_locked(q, bits, text);
    unlock_pool();
    return success;
}

static int32_t channel_read(QueueState *q, int32_t remove, uint64_t *result) {
    int text = 0;
    lock_pool();
    int success = channel_read_locked(q, remove, result, &text);
    if (text && !remove) *result = queue_decode(*result, text, 0);
    unlock_pool();
    if (text && remove) *result = queue_decode(*result, text, 1);
    return success;
}

// Only a genuinely blocked operation allocates a promise. No admission
// slot is needed to unblock a worker at the scheduler's hard capacity.
static Job *channel_park(ChannelState *state, int op, CancelState *cancel, uint64_t cancelled_tag,
                         uint64_t closed_tag, uint64_t bits, int text, int result_ref) {
    ChannelList *list = &state->waiters[op];
    ChannelWait *node = calloc(1, sizeof *node);
    Job *job = calloc(1, sizeof *job);
    if (!node || !job) FAIL("out of memory");
#ifdef CSXX_TEST_TASKS
    atomic_fetch_add(&live_jobs, 1);
#endif
    atomic_init(&job->ready, 0);
    ++state->pending;
    node->state = state;
    node->job = job;
    if (op >= CHANNEL_READABLE) job->channel_watch = node;
    job->result_ref = result_ref;
    // Only parked string reads can acquire a large private graph here.
    // Charge the reader's heap while it still owns this launch.
    if (result_ref) charge_launch(job);
    // Dropped readiness watches can be reclaimed without a peer. Count
    // their native storage even when the live heap has a large GC interval.
    else if (op == CHANNEL_READABLE || op == CHANNEL_WRITABLE)
        charge_task_bytes(sizeof *node + sizeof *job);
    node->bits = queue_encode(bits, text);
    node->text = text;
    node->cancelled_tag = cancelled_tag;
    node->closed_tag = closed_tag;
    node->list = list;
    node->prev = list->last;
    if (list->last) list->last->next = node;
    else list->first = node;
    list->last = node;
    if (cancel) {
        atomic_fetch_add_explicit(&cancel->references, 1, memory_order_relaxed);
        node->cancel = cancel;
        node->cancel_link = &cancel->channels;
        node->cancel_next = cancel->channels;
        if (cancel->channels) cancel->channels->cancel_link = &node->cancel_next;
        cancel->channels = node;
    }
    return job;
}

static void mark_channel_completion(Object *object) {
    mark((Object *)((QueueHandle *)object)->completion);
}

// Cache a task per local reader, never on the shared channel. Completion
// cannot be requested by a writer and waits for all buffered items to drain.
void *csxx_channel_completion(void *value) {
    QueueHandle *reader = value;
    QueueState *q = queue_state(value);
    if (!reader->completion) {
        Task *task = allocate(sizeof(Task), GC_TASK);
        lock_pool();
        if (!(q->closed && !q->count) && !channels_exiting)
            task->job = channel_park(q->channel, CHANNEL_DONE, NULL, 0, 0, 0, 0, 0);
        unlock_pool();
        reader->completion = task;
    }
    return reader->completion;
}

void *csxx_channel_async(void *value, int op, uint64_t bits, int text,
                         void *token, uint64_t cancelled_tag, uint64_t closed_tag) {
    QueueState *q = queue_state(value);
    if ((unsigned)op >= CHANNEL_DONE || !q->channel) FAIL("invalid channel operation");
    CancelState *cancel = token ? checked_token(token)->state : NULL;
    Task *task = allocate(sizeof(Task), GC_TASK);
    task->result_ref = op == CHANNEL_READ && text;
    // Keep native text out of the managed task result until decoded.
    uint64_t received = 0;
    int owned_text = 0;
    int error = CHANNEL_OK;
    lock_pool();
    if (cancel && atomic_load_explicit(&cancel->cancelled, memory_order_acquire)) {
        error = CHANNEL_CANCELLED;
    } else {
        ChannelList *waiters = q->channel->waiters;
        int ready;
        switch (op) {
            case CHANNEL_READ: ready = channel_read_locked(q, 1, &received, &owned_text); break;
            case CHANNEL_WRITE: ready = channel_write_locked(q, bits, text); break;
            case CHANNEL_READABLE:
                ready = q->count || (!q->capacity && waiters[CHANNEL_WRITE].first);
                break;
            default:
                ready = !q->closed && (q->count != q->capacity || waiters[CHANNEL_READ].first);
                break;
        }
        if (ready) {
            if (op == CHANNEL_READABLE || op == CHANNEL_WRITABLE) task->result = 1;
        } else if (q->closed || channels_exiting) {
            if (op == CHANNEL_READ || op == CHANNEL_WRITE) error = CHANNEL_CLOSED;
        } else if (q->channel->pending >= MAX_JOBS) {
            // Bound unobserved operations even when the application neither
            // cancels nor closes. A matching operation always gets through.
            unlock_pool();
            return NULL;
        } else {
            task->job = channel_park(q->channel, op, cancel, cancelled_tag, closed_tag,
                                     bits, op == CHANNEL_WRITE && text, task->result_ref);
            if (!q->capacity) {
                if (op == CHANNEL_READ) channel_notify(&waiters[CHANNEL_WRITABLE], 1, CHANNEL_OK);
                if (op == CHANNEL_WRITE) channel_notify(&waiters[CHANNEL_READABLE], 1, CHANNEL_OK);
            }
        }
    }
    unlock_pool();
    if (op == CHANNEL_READ) task->result = queue_decode(received, owned_text, 1);
    if (error) {
        void *saved = csxx_pending;
        const char *message = channel_message(error);
        csxx_raise(error == CHANNEL_CLOSED ? closed_tag : cancelled_tag,
                   csxx_string(message, (int64_t)strlen(message)));
        task->error = csxx_pending;
        csxx_pending = saved;
    }
    return task;
}
