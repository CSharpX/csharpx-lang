// Each callback runs only when the test drains its stream.
typedef void (*work)(void *);
typedef struct { int size; work callbacks[32]; void *args[32]; } queue;
static queue queues[2];
static int next, fail_enqueue, capture;
void setFailure(int value) { fail_enqueue = value; }
void setCapture(int value) { capture = value; }
int aclrtCreateStream(void **out) {
    assert(next < 2);
    *out = &queues[next++];
    return 0;
}
int aclrtGetDevice(int32_t *device) { *device = 5; return 0; }
int aclmdlRICaptureGetInfo(void *stream, int *state, void **model) {
    assert(stream);
    *state = capture;
    *model = 0;
    return 0;
}
int aclrtLaunchHostFunc(queue *q, work fn, void *arg) {
    assert(q && fn && arg && q->size < 32 && !capture);
    if (fail_enqueue) return 733;
    q->callbacks[q->size] = fn;
    q->args[q->size++] = arg;
    return 0;
}
int aclrtSynchronizeStream(queue *q) {
    for (int i = 0; i < q->size; i++) q->callbacks[i](q->args[i]);
    q->size = 0;
    return 0;
}
int drainQueue(queue *q) { return aclrtSynchronizeStream(q); }
int aclrtDestroyStream(queue *q) { assert(!q->size); return 0; }
int aclrtSynchronizeDevice(void) {
    for (int i = 0; i < next; i++) aclrtSynchronizeStream(&queues[i]);
    return 0;
}
static char event;
int aclrtCreateEventWithFlag(void **out, uint32_t flags) {
    assert(flags == 1);
    *out = &event;
    return 0;
}
int aclrtRecordEvent(void *evt, void *stream) {
    assert(evt == &event && stream);
    return 0;
}
int aclrtDestroyEvent(void *evt) { assert(evt == &event); return 0; }
