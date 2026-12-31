// ABI-only test double. No Ascend libraries, compiler or device are required.
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static int references, finished, active, synced, runs, live, async_copies, copies;
static char stream;
static void *workspace;
static int pending = 12345;
static unsigned selected, event_flags;
static int fail_wait, configured;
static int peer, peer_copies, peer_async, peer_planes;

int aclInit(void *path) {
    assert(!path);
    return references++ ? 100002 : 0;
}

int aclFinalizeReference(void *remaining) {
    assert(!remaining && references > 0);
    --references;
    return 0;
}

int aclrtSetDevice(int device) { return device == 1 ? 0 : 397; }
int aclrtGetDevice(int32_t *id) { assert(references > 0); *id = 1; return 0; }
const char *aclrtGetSocName(void) { return "Ascend test"; }
int aclrtGetDeviceInfo(uint32_t device, int attr, int64_t *value) {
    assert(references > 0);
    if (device == 2) { *value = INT64_MAX; return 0; }
    if (device == 3) { *value = 0; return 0; }
    if (device > 3) return 916;
    switch (attr) {
        case 201: *value = 20 + device; break;
        case 202: *value = 32; break;
        case 203: *value = 2048; break;
        case 204: *value = 192 * 1024; break;
        case 205: case 206: case 207: *value = 65535 - (attr - 205); break;
        case 209: *value = 1024; break;
        case 210: case 211: case 212: *value = 1024 >> (attr - 210); break;
        case 301: *value = (INT64_C(1) << 35) + device; break;
        case 302: *value = 123456; break;
        default: assert(0);
    }
    return 0;
}
int aclrtDeviceCanAccessPeer(int32_t *can, int32_t device, int32_t target) {
    *can = device == 1 && target == 0;
    return 0;
}
int aclrtDeviceEnablePeerAccess(int32_t target, uint32_t flags) {
    if (flags) return 357;
    assert(!peer && target == 0);
    peer = 1;
    return 0;
}
int aclrtDeviceDisablePeerAccess(int32_t target) {
    assert(peer && target == 0);
    peer = 0;
    return 0;
}
int aclrtDevicePeerAccessStatus(int32_t device, int32_t target, int32_t *enabled) {
    assert(device == 1);
    if (target != 0) return 419;
    *enabled = peer;
    return 0;
}
int aclrtMemcpy(void *dst, size_t capacity, const void *src, size_t bytes, int kind) {
    assert(peer && kind == 3 && capacity == bytes);
    if (bytes == 8) memcpy(dst, src, bytes);
    else {
        assert((uintptr_t)dst == 2 && (uintptr_t)src == 1);
        assert(bytes == (1ULL << 33) + 9);
    }
    ++peer_copies;
    return 0;
}
int aclrtMemcpyAsync(void *dst, size_t capacity, const void *src, size_t bytes, int kind, void *s) {
    assert((uintptr_t)s == 2 && (uintptr_t)dst == 2 && (uintptr_t)src == 1);
    assert(peer && kind == 3 && capacity == bytes && bytes == (1ULL << 33) + 9);
    ++peer_async;
    return 0;
}
int aclrtGetDeviceCount(uint32_t *count) { assert(references > 0); *count = 2; return 0; }
int aclrtResetDevice(int device) { assert(device == 1); ++finished; return 0; }
int aclrtPeekAtLastError(int level) { assert(level == 0); return pending; }
int aclrtGetLastError(int level) {
    int value = aclrtPeekAtLastError(level);
    pending = 0;
    return value;
}

int aclrtGetMemInfo(int attr, size_t *available, size_t *total) {
    assert(attr == 1);
    *available = (1ull << 33) + 2;
    *total = 1ull << 35;
    return 0;
}

// Deliberately different completion enum values.
int aclrtQueryEventStatus(void *event, int *status) {
    if (!event) return 77;
    *status = (uintptr_t)event == 1;
    return 0;
}
int aclrtStreamQuery(void *s, int *status) {
    if (!s) return 78;
    *status = (uintptr_t)s != 1;
    return 0;
}

int aclrtMemcpy2d(void *dst, size_t dpitch, const void *src, size_t spitch,
                  size_t width, size_t height, int kind) {
    assert(kind == 1 && dpitch == 16 && spitch == 12 && width == 8 && height == 2);
    for (size_t i = 0; i < height; ++i)
        memcpy((char *)dst + i * dpitch, (const char *)src + i * spitch, width);
    ++copies;
    return 0;
}

int aclrtMemcpy2dAsync(void *dst, size_t dpitch, const void *src, size_t spitch,
                       size_t width, size_t height, int kind, void *s) {
    if (kind == 3) {
        assert(peer && dpitch == 16 && spitch == 12 && width == 8 && height == 2);
        assert((uintptr_t)s == 2);
        for (size_t i = 0; i < height; ++i)
            memcpy((char *)dst + i * dpitch, (const char *)src + i * spitch, width);
        ++peer_planes;
        return 0;
    }
    assert(kind == 2 && dpitch == 12 && spitch == 16 && width == 8 && height == 2);
    assert((uintptr_t)s == 1);
    for (size_t i = 0; i < height; ++i)
        memcpy((char *)dst + i * dpitch, (const char *)src + i * spitch, width);
    ++async_copies;
    return 0;
}

typedef struct { int64_t *shape, *strides; float *data; int dtype; } tensor;
static struct { tensor *a, *b, *c; } executor;

void *aclCreateTensor(int64_t *shape, uint64_t rank, int type, int64_t *strides, int64_t offset,
                      int format, int64_t *storage, uint64_t storage_rank, void *data) {
    assert(rank == 2 && storage_rank == 2 && format == 2 && !offset);
    assert(type == (runs < 4 ? 0 : runs == 4 ? 1 : 27));
    int transposed = live == 1 && (runs == 3 || runs == 4);
    assert(storage[0] == shape[transposed] && storage[1] == shape[1 - transposed]);
    assert(strides[transposed] == storage[1] && strides[1 - transposed] == 1);
    tensor *t = malloc(sizeof(*t));
    *t = (tensor){shape, strides, data, type};
    ++live;
    return t;
}

int aclDestroyTensor(tensor *t) {
    assert(live > 0 && (!active || synced) && !workspace);
    --live;
    free(t);
    return 0;
}
int aclrtCreateStream(void **s) {
    assert(!active);
    *s = &stream;
    active = 1;
    synced = 0;
    return 0;
}
int aclrtDeviceGetStreamPriorityRange(int32_t *least, int32_t *greatest) {
    *least = 7;
    *greatest = 0;
    return 0;
}
int aclrtCreateStreamWithConfig(void **s, uint32_t priority, uint32_t flag) {
    assert(priority == (configured == 0 ? 7 : 0) && !flag);
    selected = priority;
    fail_wait = ++configured == 1;
    return aclrtCreateStream(s);
}
int aclrtStreamGetId(void *s, int32_t *id) {
    assert(s == &stream && active);
    *id = 731;
    return 0;
}
int aclrtStreamGetPriority(void *s, uint32_t *priority) {
    if (s != &stream || !active) return 355;
    *priority = selected;
    return 0;
}
int aclrtCreateEventWithFlag(void **e, uint32_t flags) {
    assert(flags == (event_flags ? 9 : 1));
    *e = &event_flags;
    event_flags = flags;
    return 0;
}
int aclrtDestroyEvent(void *e) { assert(e == &event_flags); return 0; }
int aclrtMalloc(void **ptr, size_t size, int policy) {
    assert(policy == 2 && size == 192 && !workspace);
    workspace = *ptr = malloc(size);
    return 0;
}
int aclrtFree(void *ptr) {
    assert(ptr == workspace && synced);
    free(ptr);
    workspace = NULL;
    return 0;
}
int aclrtSynchronizeStream(void *s) {
    assert(s == &stream && active);
    if (fail_wait) {
        fail_wait = 0;
        return 781;
    }
    synced = 1;
    return 0;
}
int aclrtDestroyStream(void *s) {
    assert(s == &stream && active && synced);
    active = 0;
    return 0;
}
int aclrtMemsetAsync(void *dst, size_t cap, int value, size_t bytes, void *s) {
    assert(cap == (runs == 4 ? 32 : 16) && value == 0 && bytes == cap && s == &stream && active && synced);
    memset(dst, value, bytes);
    return 0;
}
int aclnnMmGetWorkspaceSize(tensor *a, tensor *b, tensor *c, int8_t math, uint64_t *bytes, void **e) {
    assert(a->shape[0] == 2 && a->shape[1] == 3 && b->shape[0] == 3 && b->shape[1] == 4);
    assert(c->shape[0] == 2 && c->shape[1] == 4 && math == 0 && live == 3 && active);
    executor.a = a;
    executor.b = b;
    executor.c = c;
    *e = &executor;
    *bytes = ++runs == 2 ? 0 : 192;
    return 0;
}
int aclnnMm(void *w, uint64_t bytes, void *e, void *s) {
    assert(w == workspace && bytes == (runs == 2 ? 0 : 192) && e == &executor && s == &stream && active);
    if (runs == 3) return 919;
    if (runs > 4) {
        // Return a raw type marker only. Arithmetic is covered by SIMT and MLIR tests.
        uint16_t *a = (uint16_t *)executor.a->data;
        uint16_t *b = (uint16_t *)executor.b->data;
        uint16_t *c = (uint16_t *)executor.c->data;
        assert(a[5] == 0x1234 && b[11] == 0x5678);
        c[7] = (uint16_t)executor.c->dtype;
        return 0;
    }
    for (int i = 0; i < 2; ++i) for (int j = 0; j < 4; ++j) {
        float value = 0;
        for (int k = 0; k < 3; ++k)
            value += executor.a->data[i * 3 + k] * executor.b->data[k * executor.b->strides[0] + j * executor.b->strides[1]];
        executor.c->data[i * 4 + j] = value;
    }
    return 0;
}

__attribute__((destructor)) static void verify_cleanup(void) {
    assert(!peer && peer_copies == 5 && peer_async == 1 && peer_planes == 2);
    assert(configured == 2 && event_flags == 9);
    assert(!live && runs == 6 && !workspace && !active && synced);
    assert(!references && finished == 2 && copies == 1 && async_copies == 1);
}
