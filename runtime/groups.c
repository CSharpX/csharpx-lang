// Task.WhenAll and Task.WhenAny are local promises. Only the native
// notification graph below is shared with finishing jobs. The scheduler
// never reads a Task, an array or a pointer into the owning GC heap.
typedef struct Signal Signal;
struct Observer {
    struct Observer *next, **link;
    Signal *target;
    int32_t index;
};

struct Signal {
    Job *job;
    int32_t used, remaining, winner;
    int any;
    struct Observer observers[];
};

// The owner keeps a private snapshot of handles. A caller may immediately
// replace entries in the source array or release the array altogether.
typedef struct Group {
    Task task;
    Signal *signal;
    int64_t stride;
    const int64_t *layout;
    uint64_t cancelled_tag;
    struct Group *parent;
    int32_t count, cursor;
    Task *inputs[];
} Group;

// All observer list changes hold pool_lock. A link points at either
// Job.observers or the previous node's next field, so unlink is O(1).
static void unlink_observer(struct Observer *node) {
    if (!node->link) return;
    *node->link = node->next;
    if (node->next) node->next->link = node->link;
    node->link = NULL;
}

static void unsubscribe(Signal *s) {
    for (int32_t i = 0; i < s->used; ++i) unlink_observer(&s->observers[i]);
}

// The collector can discard a graph in either order. A live group would
// have marked its inputs, so all remaining observers here are unreachable.
static void orphan_observers(Job *job) {
    while (job->observers) unlink_observer(job->observers);
}

// Complete transitive groups iteratively. A signal must only be published
// after the inputs that made it ready. The release in publish_ready lets
// the owner reclaim the job at once. Never touch it after that point.
static void publish_groups(Job *job) {
    Job *head = job, *tail = job;
    while (head) {
        Job *finished = head;
        while (finished->observers) {
            struct Observer *node = finished->observers;
            Signal *s = node->target;
            unlink_observer(node);
            if (s->any) {
                s->winner = node->index;
                unsubscribe(s);
            } else if (--s->remaining) {
                continue;
            }
            tail->next = s->job;
            tail = s->job;
        }
        head = finished->next;
        finished->next = NULL;
        publish_ready(finished);
    }
}

static void drop_signal(Group *group) {
    Job *job = group->task.job;
    free(job);
    free(group->signal);
    group->signal = NULL;
    group->task.job = NULL;
    group->task.group = 0;
}

static void discard_group(Task *task) {
    Group *group = (Group *)task;
    lock_pool();
    orphan_observers(task->job);
    unsubscribe(group->signal);
    unlock_pool();
    drop_signal(group);
}

// WhenAny returns the very same handle, even if the winner faulted.
// It does not adopt a losing job or wait for the winner a second time.
static void cache_winner(Group *group) {
    group->task.result = (uintptr_t)group->inputs[group->signal->winner];
    group->task.result_ref = 1;
    drop_signal(group);
}

static void mark_group(Task *task) {
    Group *group = (Group *)task;
    if (group->signal->any && task_ready(task->job)) {
        cache_winner(group);
        mark((Object *)(uintptr_t)task->result);
        return;
    }
    for (int32_t i = 0; i < group->count; ++i) mark(&group->inputs[i]->object);
}

static void store_all(Task *task, Task **inputs, int32_t count, int64_t stride,
                      const int64_t *layout, uint64_t cancelled_tag) {
    Instance *error = NULL;
    for (int32_t i = 0; i < count; ++i) {
        Instance *failure = inputs[i]->error;
        if (!failure) continue;
        if (!error || error->class_tag == cancelled_tag) {
            if (error && failure->class_tag == cancelled_tag) continue;
            error = failure;
        }
    }
    task->error = error;
    if (!error && stride) {
        Array *results = csxx_array(count, stride, layout);
        for (int32_t i = 0; i < count; ++i) {
#ifdef CSXX_LISTENER
            if (inputs[i]->listener_trace)
                listener_deliver(&inputs[i]->listener_trace, "when_all");
#endif
            if (inputs[i]->result_ref == 2) {
                const Instance *boxed = (const Instance *)(uintptr_t)inputs[i]->result;
                memcpy(results->data + i * stride, boxed->data, (size_t)stride);
            } else {
                copy_result(results->data + i * stride, stride, inputs[i]->result);
            }
        }
        task->result = (uintptr_t)results;
        task->result_ref = 1;
    }
}

void *csxx_when(void *array, int32_t any, int64_t stride, const int64_t *layout,
                uint64_t cancelled_tag) {
    if (!array) {
        runtime_fault(FAULT_NULL_ARGUMENT, "task array cannot be null");
        return NULL;
    }
    Array *tasks = array;
    int32_t count = tasks->length;
    if (tasks->stride != sizeof(Task *) || tasks->rank != 1) FAIL("invalid task array");
    if (any && !count) {
        runtime_fault(FAULT_ARGUMENT, "WhenAny requires at least one task");
        return NULL;
    }
    Task **inputs = (Task **)tasks->data;
    Task *winner = NULL;
    int32_t slots = 0;
    for (int32_t i = 0; i < count; ++i) {
        if (!inputs[i]) {
            runtime_fault(FAULT_ARGUMENT, "task array contains a null element");
            return NULL;
        }
        Job *job = checked_task(inputs[i])->job;
        // Only the owner can clear a handle's job, and there is no safepoint
        // between validation and registration. Exclude cached handles and
        // adjacent aliases from the upper bound without a temporary hash set.
        if (job && (!i || inputs[i] != inputs[i - 1])) ++slots;
        if (any && !winner && task_ready(job)) winner = inputs[i];
    }

    // Validate the entire vector before returning a winner. Ready inputs
    // need neither a notification graph nor a trip through the pool lock.
    // WhenAll may skip adoption only if all results are already local.
    if (winner || !slots) {
        Task *task = allocate(sizeof(Task), GC_TASK);
        if (winner) {
            task->result = (uintptr_t)winner;
            task->result_ref = 1;
        } else {
            store_all(task, inputs, count, stride, layout, cancelled_tag);
        }
        return task;
    }

    Group *group = allocate(sizeof(Group) + (size_t)count * sizeof(Task *), GC_TASK);
    memcpy(group->inputs, tasks->data, (size_t)count * sizeof(Task *));
    group->count = count;
    group->stride = stride;
    group->layout = layout;
    group->cancelled_tag = cancelled_tag;
    group->task.group = 1;
    // The synthetic job can be waited on or used as a dependency but never
    // executes user code, owns a heap or consumes a pool admission slot.
    size_t signal_bytes = sizeof(Signal) + (size_t)slots * sizeof(struct Observer);
    Signal *s = calloc(1, signal_bytes);
    Job *job = calloc(1, sizeof(Job));
    if (!s || !job) FAIL("out of memory");
    // The managed snapshot only accounts for the input pointers. Charge
    // the native graph too, so discarded subscriptions can be unlinked at
    // a safepoint even when the ordinary heap interval is large.
    charge_task_bytes(sizeof *job + signal_bytes);
    group->task.job = s->job = job;
    group->signal = s;
    s->any = any;
    s->winner = -1;
    atomic_init(&job->ready, 0);

    lock_pool();
    for (int32_t i = 0; i < count; ++i) {
        Job *input = inputs[i]->job;
        if (task_ready(input)) {
            if (!any) continue;
            s->winner = i;
            unsubscribe(s);
            break;
        }
        // While we hold pool_lock, our own node stays at the head of
        // this job's list, even for nonadjacent aliases. One notification
        // suffices. Keep every original position for result/error ordering.
        if (input->observers && input->observers->target == s) continue;
        struct Observer *node = &s->observers[s->used++];
        node->target = s;
        node->index = i;
        node->link = &input->observers;
        node->next = input->observers;
        if (node->next) node->next->link = &node->next;
        input->observers = node;
        ++s->remaining;
    }
    if (s->winner >= 0 || !s->remaining)
        atomic_store_explicit(&job->ready, 1, memory_order_release);
    unlock_pool();
    return group;
}

// Only the owner may transfer a result graph. No safepoint runs during
// materialization. Walk arbitrarily deep promise chains without recursion.
static void resolve_group(Task *task) {
    wait_for_job(task->job);
    Group *group = (Group *)task;
    while (group) {
        if (group->signal->any) {
            cache_winner(group);
        } else if (group->cursor < group->count) {
            Task *input = group->inputs[group->cursor++];
            if (input->group) {
                Group *child = (Group *)input;
                child->parent = group;
                group = child;
            } else {
                heap = join_task(input, heap, 1);
            }
            continue;
        } else {
            store_all(&group->task, group->inputs, group->count, group->stride,
                      group->layout, group->cancelled_tag);
            drop_signal(group);
        }
        Group *parent = group->parent;
        group->parent = NULL;
        group = parent;
    }
}
