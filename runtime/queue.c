// A queue has one GC wrapper per owning heap. All shared storage is native.
// Segments hold scalar bits or owned UTF-8 copies, never managed pointers.
enum { QUEUE_SLOTS = 64 };
static void drop_queue_input(uint64_t bits, int kind) {
    if (bits && native_payload(kind))
        release_native_payload(kind, ((Instance *)(uintptr_t)bits)->data);
}
// Keep these values in sync with the LLVM queue intrinsics. A completed
// collection still permits reads until the queue is empty.
enum { QUEUE_UNAVAILABLE = -4, QUEUE_CANCELED = -3, QUEUE_DISPOSED = -2, QUEUE_CLOSED = -1 };
enum QueueProperty { QUEUE_COUNT, QUEUE_CAPACITY, QUEUE_ADDING_COMPLETED, QUEUE_COMPLETED };
typedef struct QueueBlock {
    struct QueueBlock *next;
    int first, count;
    uint64_t items[QUEUE_SLOTS];
} QueueBlock;

typedef struct {
    int32_t bytes, units;
    char data[];
} QueueText;

typedef struct QueueGraph {
    uint8_t kind; // 1 = string, 2 = instance, 3 = array
    size_t bytes;
    int32_t units, arr_len;
    int64_t arr_stride;
    uint32_t identity;
    uint64_t class_tag;
    const int64_t *layout;
    Array *shared_array;
    size_t child_count;
    struct QueueGraph **children;
    unsigned char data[];
} QueueGraph;

static void free_queue_graph(QueueGraph *g) {
    if (!g) return;
#ifdef CSXX_TASKS
    if (g->shared_array) {
        if (atomic_fetch_sub_explicit(&g->shared_array->owners, 1, memory_order_acq_rel) == 1) {
            release_array(g->shared_array);
        }
    }
#endif
    for (size_t i = 0; i < g->child_count; ++i) free_queue_graph(g->children[i]);
    free(g->children);
    free(g);
}

static QueueGraph *encode_queue_graph(const void *obj_ptr) {
    if (!obj_ptr) return NULL;
    const Object *obj = obj_ptr;
    if (obj->kind == GC_LITERAL || obj->kind == GC_STRING) {
        const Text *t = obj_ptr;
        QueueGraph *g = calloc(1, sizeof *g + (size_t)t->bytes);
        if (!g) FAIL("out of memory");
        g->kind = 1;
        g->bytes = t->bytes;
        g->units = t->units;
        if (t->bytes) memcpy(g->data, t->data, (size_t)t->bytes);
        return g;
    }
    if (obj->kind == GC_ARRAY) {
        const Array *arr = obj_ptr;
        if (arr->rank != 1) FAIL("unsupported multi-dimensional array in queue payload");
        const Array *storage = array_storage((Array *)arr);
        if (arr->layout) {
            // Each element may be a mixed struct. Preserve scalar bytes and
            // recursively copy every pointer at the GC layout's offsets.
            size_t payload = (size_t)arr->length * (size_t)arr->stride;
            if (payload > SIZE_MAX - sizeof(QueueGraph)) FAIL("queue payload too large");
            QueueGraph *g = calloc(1, sizeof *g + payload);
            if (!g) FAIL("out of memory");
            g->kind = 3;
            g->identity = obj->identity;
            g->arr_len = arr->length;
            g->arr_stride = arr->stride;
            g->layout = arr->layout;
            g->bytes = payload;
            size_t refs = (size_t)arr->layout[0];
            g->child_count = (size_t)arr->length * refs;
            if (payload) memcpy(g->data, storage->data, payload);
            if (g->child_count) {
                g->children = calloc(g->child_count, sizeof(QueueGraph *));
                if (!g->children) FAIL("out of memory");
                size_t child = 0;
                for (int32_t i = 0; i < arr->length; ++i) {
                    for (size_t k = 1; k <= refs; ++k) {
                        void *elem = NULL;
                        size_t at = (size_t)i * (size_t)arr->stride + (size_t)arr->layout[k];
                        memcpy(&elem, g->data + at, sizeof elem);
                        memset(g->data + at, 0, sizeof elem);
                        g->children[child++] = encode_queue_graph(elem);
                    }
                }
            }
            return g;
        }
#ifdef CSXX_TASKS
        QueueGraph *g = calloc(1, sizeof *g);
        if (!g) FAIL("out of memory");
        g->kind = 3;
        g->identity = obj->identity;
        g->arr_len = arr->length;
        g->arr_stride = arr->stride;
        atomic_fetch_add_explicit(&((Array *)storage)->owners, 1, memory_order_relaxed);
        g->shared_array = (Array *)storage;
        return g;
#else
        size_t payload = (size_t)(uint32_t)arr->length * (size_t)(uint32_t)arr->stride;
        QueueGraph *g = calloc(1, sizeof *g + payload);
        if (!g) FAIL("out of memory");
        g->kind = 3;
        g->identity = obj->identity;
        g->arr_len = arr->length;
        g->arr_stride = arr->stride;
        g->bytes = payload;
        if (payload) memcpy(g->data, storage->data, payload);
        return g;
#endif
    }
    if (obj->kind != GC_INSTANCE) FAIL("unsupported queue graph payload");
    const Instance *inst = obj_ptr;
    size_t payload = obj->size - sizeof(Instance);
    QueueGraph *g = calloc(1, sizeof *g + payload);
    if (!g) FAIL("out of memory");
    g->kind = 2;
    g->bytes = payload;
    g->identity = obj->identity;
    g->class_tag = inst->class_tag;
    g->layout = inst->layout;
    if (payload) memcpy(g->data, inst->data, payload);
    if (inst->layout && inst->layout[0] > 0) {
        int32_t refs = (int32_t)inst->layout[0];
        g->child_count = refs;
        g->children = calloc((size_t)refs, sizeof(QueueGraph *));
        if (!g->children) FAIL("out of memory");
        for (int32_t k = 0; k < refs; ++k) {
            size_t at = (size_t)inst->layout[k + 1];
            void *child = NULL;
            memcpy(&child, inst->data + at, sizeof child);
            memset(g->data + at, 0, sizeof child);
            g->children[k] = encode_queue_graph(child);
        }
    }
    return g;
}

static void *decode_queue_graph(const QueueGraph *g) {
    if (!g) return NULL;
    if (g->kind == 1) return copy_text((const char *)g->data, g->bytes, g->units);
    if (g->kind == 3) {
#ifdef CSXX_TASKS
        if (g->shared_array) {
            Array *copy = allocate(sizeof(Array), GC_ARRAY);
            copy->object.identity = g->identity;
            copy->length = g->arr_len;
            copy->stride = g->arr_stride;
            copy->columns = g->arr_len;
            copy->rank = 1;
            atomic_fetch_add_explicit(&g->shared_array->owners, 1, memory_order_relaxed);
            copy->storage = g->shared_array;
            return copy;
        }
#endif
        Array *copy = new_array(g->arr_len, g->arr_stride, g->layout, 0);
        copy->object.identity = g->identity;
        if (g->bytes) memcpy(copy->data, g->data, g->bytes);
        if (g->layout) {
            size_t child = 0;
            for (int32_t i = 0; i < g->arr_len; ++i) {
                for (int64_t k = 1; k <= g->layout[0]; ++k) {
                    size_t at = (size_t)i * (size_t)g->arr_stride + (size_t)g->layout[k];
                    void *elem = decode_queue_graph(g->children[child++]);
                    memcpy(copy->data + at, &elem, sizeof elem);
                }
            }
        }
        return copy;
    }
    Instance *inst = csxx_object(g->bytes ? g->bytes : 1, g->layout, g->class_tag);
    inst->object.identity = g->identity;
    if (g->bytes) memcpy(inst->data, g->data, (size_t)g->bytes);
    for (size_t k = 0; k < g->child_count; ++k) {
        size_t at = (size_t)g->layout[k + 1];
        void *child = decode_queue_graph(g->children[k]);
        memcpy(inst->data + at, &child, sizeof child);
    }
    return inst;
}

static void free_queue_payload(uint64_t bits, int text) {
    if (!bits || !text) return;
    if (text == 1) free((void *)(uintptr_t)bits);
    else {
        QueueGraph *graph = (QueueGraph *)(uintptr_t)bits;
        release_native_payload(text, graph->data);
        free_queue_graph(graph);
    }
}

typedef struct {
    atomic_size_t owners;
#ifdef _WIN32
    SRWLOCK lock;
#else
    pthread_mutex_t lock;
#endif
    QueueBlock *head, *tail;
    int32_t count, text;
    int32_t capacity, closed, disposed;
#ifdef CSXX_TASKS
    int waiting;
#endif
#ifdef CSXX_CHANNELS
    struct ChannelState *channel;
#endif
} QueueState;

typedef struct {
    Object object;
    const int64_t *layout;
    uint64_t class_tag;
    QueueState *state;
#ifdef CSXX_CHANNELS
    Task *completion;
#endif
} QueueHandle;

_Static_assert(offsetof(QueueHandle, class_tag) == offsetof(Instance, class_tag),
               "queue wrapper ABI mismatch");

#ifdef CSXX_CHANNELS
static int32_t channel_count(QueueState *q);
static int32_t channel_push(QueueState *q, uint64_t bits, int32_t text);
static int32_t channel_read(QueueState *q, int32_t remove, uint64_t *result);
static void release_channel(QueueState *q);
#endif

static QueueState *queue_state(void *value) {
    QueueHandle *handle = value;
    if (!handle || handle->object.kind != GC_QUEUE) FAIL("expected a concurrent queue");
    return handle->state;
}

static void lock_queue(QueueState *q) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&q->lock);
#else
    if (pthread_mutex_lock(&q->lock)) FAIL("cannot lock queue");
#endif
}

static void unlock_queue(QueueState *q) {
#ifdef _WIN32
    ReleaseSRWLockExclusive(&q->lock);
#else
    if (pthread_mutex_unlock(&q->lock)) FAIL("cannot unlock queue");
#endif
}

#ifdef CSXX_TASKS
// Park the native stack without handing its GC heap or payload to another
// worker. The caller retains the queue and token wrappers. The list holds
// only native pointers and is protected by pool_lock. A wait holds the
// queue lock before taking pool_lock, never in the opposite order.
typedef struct QueueWait {
    struct QueueWait *next;
    QueueState *queue;
    CancelState *cancel;
    TaskCondition changed;
} QueueWait;
static QueueWait *queue_waits;

// Called by cancellation and shutdown with pool_lock held.
static void cancel_queue_waits(CancelState *state) {
    for (QueueWait *w = queue_waits; w; w = w->next)
        if (!state || state == w->cancel) wake_one(&w->changed);
}

// Called with the collection lock. ConcurrentQueue and uncontended
// BlockingCollection operations do not take the scheduler lock.
static void queue_changed(QueueState *q) {
    if (!q->waiting) return;
    lock_pool();
    for (QueueWait *w = queue_waits; w; w = w->next)
        if (w->queue == q) wake_one(&w->changed);
    unlock_pool();
}

// A worker cannot recursively execute another blocking producer or
// consumer on this stack. That job could in turn need the outer job to
// resume first. Leave one runnable thread, up to a bounded reserve.
static int queue_park(QueueState *q, CancelState *token, int64_t deadline) {
    enum { MAX_REPLACEMENTS = 8 };
    lock_pool();
    if (token && atomic_load_explicit(&token->cancelled, memory_order_acquire)) {
        unlock_pool();
        return QUEUE_CANCELED;
    }
    if (pool.closing_queues || (in_worker && pool.count == pool.blocked + 1 &&
        (pool.count >= MAX_WORKERS || pool.count >= pool.limit + MAX_REPLACEMENTS || !grow_pool()))) {
        unlock_pool();
        return QUEUE_UNAVAILABLE;
    }
    QueueWait waiter = {.next = queue_waits, .queue = q, .cancel = token};
    init_condition(&waiter.changed);
    queue_waits = &waiter;
    ++q->waiting;
    unlock_queue(q);
    if (in_worker) {
        ++pool.blocked;
        --active_workers;
        if (pool.head) wake_one(&work);
    }
    if (deadline) {
        int64_t remaining = deadline - csxx_timestamp();
        if (remaining > 0) wait_ns(&waiter.changed, remaining);
    } else {
        wait_for(&waiter.changed);
    }
    if (in_worker) {
        ++active_workers;
        --pool.blocked;
    }
    QueueWait **link = &queue_waits;
    while (*link != &waiter) link = &(*link)->next;
    *link = waiter.next;
    drop_condition(&waiter.changed);
    unlock_pool();
    lock_queue(q);
    --q->waiting;
    return 1;
}

// Enter and leave with the collection lock held. Recheck after every
// notification. A wakeup reserves neither an item nor a free slot.
static int queue_wait(QueueState *q, int push, int32_t ms, void *token) {
    CancelState *cancel = token ? checked_token(token)->state : NULL;
    int64_t deadline = ms > 0 ? csxx_timestamp() + (int64_t)ms * 1000000 : 0;
    for (;;) {
        if (q->disposed) return QUEUE_DISPOSED;
        if (cancel && atomic_load_explicit(&cancel->cancelled, memory_order_acquire))
            return QUEUE_CANCELED;
        if (push && q->closed) return QUEUE_CLOSED;
        if (push ? q->count != q->capacity : q->count > 0) return 1;
        if (q->closed || !ms || (deadline && csxx_timestamp() >= deadline)) return 0;
        int status = queue_park(q, cancel, deadline);
        if (status < 0) return status;
    }
}
#else
static void queue_changed(QueueState *q) { (void)q; }
#endif

void *csxx_queue_new(uint64_t tag) {
    QueueHandle *handle = allocate(sizeof(QueueHandle), GC_QUEUE);
    QueueState *q = calloc(1, sizeof *q);
    if (!q) FAIL("out of memory");
    atomic_init(&q->owners, 1);
    q->capacity = -1;
#ifdef _WIN32
    InitializeSRWLock(&q->lock);
#else
    if (pthread_mutex_init(&q->lock, NULL)) FAIL("cannot initialize queue");
#endif
    handle->class_tag = tag;
    handle->state = q;
    return handle;
}

#ifdef CSXX_TASKS
static uint64_t copy_queue(Job *job, void *value) {
    QueueHandle *source = value;
    QueueState *q = queue_state(value);
    QueueHandle *copy = job_allocate(job, sizeof(QueueHandle), GC_QUEUE);
    copy->object.identity = source->object.identity;
    copy->class_tag = source->class_tag;
    copy->state = q;
    atomic_fetch_add_explicit(&q->owners, 1, memory_order_relaxed);
    return (uint64_t)(uintptr_t)copy;
}
#endif

// Two wrappers can reach the same heap if a worker returns its queue.
// An IDisposable reference can also point to a non-queue class.
int32_t csxx_queue_equal(void *a, void *b) {
    if (a == b) return 1;
    if (!a || !b || ((Object *)a)->kind != GC_QUEUE || ((Object *)b)->kind != GC_QUEUE) return 0;
    return queue_state(a) == queue_state(b);
}

// A block is a ring. A bounded producer/consumer stream that stays
// within one block can reuse its vacated slots even if it never empties.
static int queue_slot(const QueueBlock *block, int offset) {
    return (block->first + offset) % QUEUE_SLOTS;
}

static void free_blocks(QueueBlock *block, int text) {
    while (block) {
        QueueBlock *next = block->next;
        if (text) {
            for (int i = 0; i < block->count; ++i)
                free_queue_payload(block->items[queue_slot(block, i)], text);
        }
        free(block);
        block = next;
    }
}

static void release_queue(Object *object) {
    QueueState *q = queue_state(object);
    if (atomic_fetch_sub_explicit(&q->owners, 1, memory_order_acq_rel) != 1) return;
#ifdef CSXX_CHANNELS
    if (q->channel) release_channel(q);
#endif
    free_blocks(q->head, q->text);
#ifndef _WIN32
    if (pthread_mutex_destroy(&q->lock)) FAIL("cannot destroy queue");
#endif
    free(q);
}

// Called only by the validating constructor, before publication.
void csxx_queue_limit(void *value, int32_t capacity) {
    queue_state(value)->capacity = capacity;
}

int32_t csxx_queue_query(void *value, int32_t property) {
    QueueState *q = queue_state(value);
#ifdef CSXX_CHANNELS
    if (q->channel) return channel_count(q);
#endif
    lock_queue(q);
    int32_t result = QUEUE_DISPOSED;
    if (!q->disposed) {
        switch (property) {
            case QUEUE_COUNT: result = q->count; break;
            case QUEUE_CAPACITY: result = q->capacity; break;
            case QUEUE_ADDING_COMPLETED: result = q->closed; break;
            case QUEUE_COMPLETED: result = q->closed && !q->count; break;
            default: FAIL("invalid queue property");
        }
    }
    unlock_queue(q);
    return result;
}

int32_t csxx_queue_complete(void *value) {
    QueueState *q = queue_state(value);
    lock_queue(q);
    int32_t result = q->disposed ? QUEUE_DISPOSED : 1;
    q->closed = 1;
    queue_changed(q);
    unlock_queue(q);
    return result;
}

void csxx_queue_clear(void *value, int32_t dispose) {
    QueueState *q = queue_state(value);
    lock_queue(q);
    QueueBlock *head = q->head;
    int text = q->text;
    q->head = q->tail = NULL;
    q->count = 0;
    if (dispose) q->disposed = 1;
    queue_changed(q);
    unlock_queue(q);
    free_blocks(head, text);
}

// Callers hold the collection lock or, for channels, pool_lock.
// QueueText ownership can move directly from a parked writer to a slot.
static uint64_t queue_encode(uint64_t bits, int32_t text) {
    if (text == 1 && bits) {
        const Text *source = (const Text *)(uintptr_t)bits;
        QueueText *copy = malloc(sizeof *copy + (size_t)source->bytes);
        if (!copy) FAIL("out of memory");
        copy->bytes = source->bytes;
        copy->units = source->units;
        if (copy->bytes) memcpy(copy->data, source->data, (size_t)copy->bytes);
        bits = (uintptr_t)copy;
    } else if (text >= 2 && bits) {
        bits = (uintptr_t)encode_queue_graph((const void *)(uintptr_t)bits);
    }
    return bits;
}

static void queue_append(QueueState *q, uint64_t bits, int32_t text) {
    if (q->count == INT32_MAX) FAIL("queue capacity exceeded");
    if (q->count && q->text != text) FAIL("inconsistent queue payload type");
    q->text = text;
    if (!q->tail || q->tail->count == QUEUE_SLOTS) {
        QueueBlock *block = calloc(1, sizeof *block);
        if (!block) FAIL("out of memory");
        if (q->tail) q->tail->next = block;
        else q->head = block;
        q->tail = block;
    }
    q->tail->items[queue_slot(q->tail, q->tail->count)] = bits;
    ++q->tail->count;
    ++q->count;
}

static uint64_t queue_take(QueueState *q, int32_t remove) {
    QueueBlock *head = q->head;
    uint64_t bits = head->items[head->first];
    if (remove) {
        --q->count;
        head->first = queue_slot(head, 1);
        if (!--head->count) {
            if (head->next) {
                q->head = head->next;
                free(head);
            } else {
                // Keep one empty block for alternating enqueue/dequeue.
                head->first = 0;
            }
        }
    }
    return bits;
}

static uint64_t queue_decode(uint64_t bits, int32_t is_text, int32_t remove) {
    if (is_text == 1 && bits) {
        QueueText *text = (QueueText *)(uintptr_t)bits;
        // A dequeue owns the removed bytes. A peek must keep the lock until
        // the local copy is complete. copy_text never invokes a GC safepoint.
        bits = (uintptr_t)copy_text(text->data, text->bytes, text->units);
        if (remove) free(text);
    } else if (is_text >= 2 && bits) {
        QueueGraph *graph = (QueueGraph *)(uintptr_t)bits;
        bits = (uintptr_t)decode_queue_graph(graph);
        if (remove) free_queue_graph(graph);
    }
    return bits;
}

int32_t csxx_queue_push(void *value, uint64_t bits, int32_t text) {
    QueueState *q = queue_state(value);
    if (!take_native_input(bits, text)) return 0;
#ifdef CSXX_CHANNELS
    if (q->channel) {
        int success = channel_push(q, bits, text);
        if (!success) drop_queue_input(bits, text);
        return success;
    }
#endif
    // Admission and publication use the same lock as completion. A failed
    // TryAdd never allocates a block or copies a rejected string.
    lock_queue(q);
    if (q->disposed || q->closed || q->count == q->capacity) {
        int32_t status = q->disposed ? QUEUE_DISPOSED : q->closed ? QUEUE_CLOSED : 0;
        unlock_queue(q);
        drop_queue_input(bits, text);
        return status;
    }
    queue_append(q, queue_encode(bits, text), text);
    queue_changed(q);
    unlock_queue(q);
    return 1;
}

int32_t csxx_queue_read(void *value, int32_t remove, uint64_t *result) {
    QueueState *q = queue_state(value);
#ifdef CSXX_CHANNELS
    if (q->channel) return channel_read(q, remove, result);
#endif
    lock_queue(q);
    if (!q->count) {
        int32_t status = q->disposed ? QUEUE_DISPOSED : 0;
        unlock_queue(q);
        *result = 0;
        return status;
    }
    uint64_t bits = queue_take(q, remove);
    int32_t text = q->text;
    if (remove) {
        queue_changed(q);
        unlock_queue(q);
    }
    bits = queue_decode(bits, text, remove);
    if (!remove) unlock_queue(q);
    *result = bits;
    return 1;
}

#ifdef CSXX_TASKS
int32_t csxx_queue_wait_push(void *value, uint64_t bits, int32_t text, int32_t ms, void *token) {
    QueueState *q = queue_state(value);
    if (!take_native_input(bits, text)) return 0;
    lock_queue(q);
    int status = queue_wait(q, 1, ms, token);
    if (status == 1) {
        queue_append(q, queue_encode(bits, text), text);
        queue_changed(q);
    }
    unlock_queue(q);
    if (status != 1) drop_queue_input(bits, text);
    return status;
}

int32_t csxx_queue_wait_take(void *value, uint64_t *result, int32_t ms, void *token) {
    QueueState *q = queue_state(value);
    lock_queue(q);
    int status = queue_wait(q, 0, ms, token);
    int text = q->text;
    uint64_t bits = 0;
    if (status == 1) {
        bits = queue_take(q, 1);
        queue_changed(q);
    }
    unlock_queue(q);
    *result = queue_decode(bits, text, 1);
    return status;
}
#endif

// A snapshot is one operation, including the count and the text copies.
// The new array belongs entirely to the caller and needs no synchronization.
void *csxx_queue_snapshot(void *value, int64_t stride, const int64_t *layout) {
    QueueState *q = queue_state(value);
    lock_queue(q);
    if (q->disposed) {
        unlock_queue(q);
        return NULL;
    }
    Array *copy = csxx_array(q->count, stride, layout);
    unsigned char *slot = copy->data;
    for (QueueBlock *block = q->head; block; block = block->next) {
        for (int i = 0; i < block->count; ++i) {
            uint64_t bits = block->items[queue_slot(block, i)];
            if (q->text == 1 && bits) {
                const QueueText *text = (const QueueText *)(uintptr_t)bits;
                bits = (uintptr_t)copy_text(text->data, text->bytes, text->units);
            } else if (q->text == 2 && bits) {
                bits = (uintptr_t)decode_queue_graph((const QueueGraph *)(uintptr_t)bits);
            } else if (q->text >= QUEUE_STRUCT) {
                if (bits) {
                    const Instance *boxed = decode_queue_graph((const QueueGraph *)(uintptr_t)bits);
                    memcpy(slot, boxed->data, (size_t)stride);
                } else {
                    memset(slot, 0, (size_t)stride);
                }
                slot += stride;
                continue;
            }
            copy_result(slot, stride, bits);
            slot += stride;
        }
    }
    unlock_queue(q);
    return copy;
}
