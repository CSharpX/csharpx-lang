// ABI double for DRM and the stream-ordered portion of CANN. Real file
// descriptors catch wrong ownership, including consumption on failed import.
#include <assert.h>
#include <fcntl.h>
#include <stdint.h>
#include <unistd.h>

static int source = -1, enabled = 1, open_nodes, signals, resets, waits;
static uint32_t token, live[4];
static uint64_t points[4];

int makeSource(uint32_t slot) {
    assert(slot < 4 && !live[slot]);
    token = slot;
    source = open("/dev/null", O_RDONLY);
    assert(source >= 0);
    return source;
}
int isOpen(int fd) { return fcntl(fd, F_GETFD) != -1; }
void capabilities(int state) { enabled = state; }
int counters(int what) {
    if (what == 0) return open_nodes;
    if (what == 1) return signals;
    if (what == 2) return resets;
    return waits;
}
uint64_t currentPoint(int i) { return points[i]; }

int drmOpenRender(int minor) {
    if (minor != 129) return -1;
    int fd = open("/dev/null", O_RDONLY);
    assert(fd >= 0);
    ++open_nodes;
    return fd;
}
int drmClose(int fd) {
    assert(open_nodes > 0 && isOpen(fd));
    --open_nodes;
    return close(fd);
}
int drmGetCap(int fd, uint64_t cap, uint64_t *value) {
    assert(isOpen(fd) && (cap == 0x13 || cap == 0x14));
    *value = enabled;
    return 0;
}
int drmSyncobjFDToHandle(int fd, int opaque, uint32_t *out) {
    assert(fd != opaque && isOpen(fd) && opaque == source && isOpen(opaque));
    if (token == 0) return -1;
    live[token] = fd;
    *out = token;
    return 0;
}
int drmSyncobjDestroy(int fd, uint32_t key) {
    assert(key && key < 4 && live[key] == (uint32_t)fd && isOpen(fd));
    live[key] = 0;
    return 0;
}
static void valid(int fd, uint32_t *key, uint32_t count) {
    assert(count == 1 && *key && *key < 4 && live[*key] == (uint32_t)fd && isOpen(fd));
}
int drmSyncobjSignal(int fd, uint32_t *keys, uint32_t n) {
    valid(fd, keys, n);
    assert(*keys == 1 && !points[1]);
    signals++;
    points[1] = 1;
    return 0;
}
int drmSyncobjWait(int fd, uint32_t *keys, uint32_t n, int64_t timeout, uint32_t flags, uint32_t *first) {
    valid(fd, keys, n);
    assert(*keys == 1 && timeout == INT64_MAX && flags == 2);
    *first = 0;
    waits++;
    return points[1] ? 0 : -1;
}
int drmSyncobjReset(int fd, uint32_t *keys, uint32_t n) {
    valid(fd, keys, n);
    assert(*keys == 1 && points[1]);
    resets++;
    points[1] = 0;
    return 0;
}
int drmSyncobjTimelineSignal(int fd, uint32_t *keys, uint64_t *values, uint32_t n) {
    valid(fd, keys, n);
    assert(*keys > 1 && *values);
    signals++;
    points[*keys] = *values;
    return 0;
}
int drmSyncobjTimelineWait(int fd, uint32_t *keys, uint64_t *values, uint32_t n,
                           int64_t timeout, uint32_t flags, uint32_t *first) {
    valid(fd, keys, n);
    assert(*keys > 1 && *values && timeout == INT64_MAX && flags == 2);
    *first = 0;
    waits++;
    return *values <= points[*keys] ? 0 : -1;
}

// Each callback runs only when the test drains its stream. An actual wait
// above the last signaled value is replaced by a deterministic I/O error.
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
