// ABI-only test double. No Ascend libraries, compiler or device are required.
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static int references, finished, active, synced, runs, live, async_copies, copies;
static char stream;
static void *workspace;
static void *array_storage;
static void *image_storage;
static int image_copy, image_fences, image_frees;
static int array_fences, array_frees;
static int pending = 12345;
static unsigned selected, event_flags;
static int fail_wait, configured, pool_allocations, pool_failed;
static int peer, peer_copies, peer_async, peer_planes;
static int dag_event, dag_words, dag_bytes, dag_waits;
static void *graph_storage;
static int mem_event, mem_fences, mem_attempts, mem_releases, mem_allocs;
static int capturing, graph_live, dispatches, fence, waits, releases;
#define INSTANCE ((void *)(uintptr_t)0x200000321ULL)

// CANN memory keys are 64 bytes plus NUL. Imported and exported addresses
// close by key, but only the exporting process frees the original allocation.
typedef struct { unsigned char reserved[64]; } ipc_event_handle;
static unsigned char ipc_storage[417];
static unsigned char shared_pool[619];
static int shared_grants, shared_imports, shared_closes, shared_releases;
static int ipc_granted, ipc_export, ipc_import, ipc_closed, ipc_freed, ipc_opened, ipc_destroyed;

int aclrtDeviceGetBareTgid(int32_t *pid) { *pid = 83417; return 0; }

int aclrtMemGetAddressRange(void *ptr, void **base, size_t *size) {
    if (ptr == shared_pool) {
        *base = shared_pool;
        *size = sizeof(shared_pool);
        return 0;
    }
    assert(ptr == ipc_storage || ptr == ipc_storage+1);
    *base = ipc_storage;
    *size = sizeof(ipc_storage);
    return 0;
}

int aclrtIpcMemGetExportKey(void *ptr, size_t size, char *key, size_t len, uint64_t flags) {
    if (ptr == shared_pool) {
        assert(size == sizeof(shared_pool) && len == 65 && !flags && !shared_grants);
        memset(key, 'P', 64);
        key[64] = 0;
        return 0;
    }
    assert(ptr == ipc_storage && size == sizeof(ipc_storage) && len == 65 && !flags);
    assert(ipc_export < 2);
    if (!ipc_export++) return 888;
    memset(key, 'X', 64);
    key[63] = 'Z';
    key[64] = 0;
    return 0;
}

int aclrtIpcMemSetImportPid(const char *key, int32_t *pid, size_t n) {
    if (key[0] == 'P') {
        assert(key[63] == 'P' && key[64] == 0 && n == 1 && *pid == 83417);
        return shared_grants++ ? 0 : 893;
    }
    assert(key[0] == 'X' && key[63] == 'Z' && key[64] == 0 && n == 1 && *pid == 83417);
    ipc_granted++;
    return 0;
}

int aclrtIpcMemImportByKey(void **ptr, const char *key, uint64_t flags) {
    if (key[0] == 'P') {
        assert(key[63] == 'P' && key[64] == 0 && flags == 1 && shared_imports == 0);
        shared_imports++;
        *ptr = shared_pool;
        return 0;
    }
    assert(ipc_granted == 1 && flags == 1 && ipc_import < 2);
    assert(key[0] == 'Y' && key[63] == 'Z' && key[64] == 0);
    *ptr = &ipc_import;
    return ipc_import++ ? 0 : 889;
}

int aclrtIpcMemClose(const char *key) {
    if (key[0] == 'P') {
        assert(key[63] == 'P' && key[64] == 0 && shared_closes < 2);
        return shared_closes++ ? 0 : 894;
    }
    assert(ipc_import == 2 && key[63] == 'Z' && key[64] == 0);
    if (key[0] == 'Y') {
        assert(ipc_closed < 2);
        return ipc_closed++ ? 0 : 890;
    }
    assert(key[0] == 'X' && ipc_closed >= 2 && ipc_closed < 4);
    return ipc_closed++ == 2 ? 891 : 0;
}

int aclrtCreateEventExWithFlag(void **e, uint32_t flag) {
    assert(flag == 64 && ipc_freed == 1);
    *e = &ipc_export;
    return 0;
}

int aclrtIpcGetEventHandle(void *event, ipc_event_handle *h) {
    assert(event == &ipc_export);
    for (int i=0; i<64; i++) h->reserved[i] = (unsigned char)(i*5+3);
    return 0;
}

int aclrtIpcOpenEventHandle(ipc_event_handle h, void **event) {
    assert(!ipc_opened++);
    for (int i=0; i<64; i++) assert(h.reserved[i] == (unsigned char)(i*5+3));
    *event = &ipc_opened;
    return 0;
}

int gpu_invoke_host(void (*fn)(void*), void *data) {
    fn(data);
    return 0;
}

int aclmdlRICaptureThreadExchangeMode(int *mode) {
    assert(*mode == 2);
    *mode = 1;
    return 0;
}
int aclmdlRICaptureBegin(void *s, int mode) {
    assert(active && s == &stream && mode == 1 && !graph_live && !capturing);
    capturing = 1;
    return 0;
}
int aclmdlRICaptureEnd(void *s, void **model) {
    assert(active && s == &stream && capturing);
    capturing = 0;
    graph_live = 1;
    *model = INSTANCE;
    return 0;
}
int aclmdlRICaptureGetInfo(void *s, int *status, void **model) {
    assert(s == &stream && active);
    *status = capturing;
    *model = capturing ? INSTANCE : NULL;
    return 0;
}
int aclmdlRIGetId(void *model, uint32_t *id) {
    assert(model == INSTANCE && capturing);
    *id = 0xf0000001u;
    return 0;
}
int aclmdlRIExecuteAsync(void *model, void *s) {
    assert(s == &stream && active && model == INSTANCE && graph_live);
    if (!dispatches++) return 771;
    return 0;
}
int aclrtRecordEvent(void *event, void *s) {
    if (event == &mem_event) {
        assert(s == &stream && active && graph_storage && mem_event == mem_attempts);
        ++mem_event;
        return 0;
    }
    if (event == &dag_event) {
        assert(s == &stream && active && dag_event == 1 && dag_words == 3 && dag_bytes == 4);
        dag_event = 2;
        return 0;
    }
    assert(s == &stream && active && graph_live && event == &fence && !waits);
    assert(fence + 2 == dispatches);
    ++fence;
    return 0;
}
int aclrtSynchronizeEvent(void *event) {
    if (event == &mem_event) {
        assert(mem_event == 3 && graph_storage);
        return !mem_fences++ ? 791 : 0;
    }
    if (event == &dag_event) {
        assert(dag_event == 2);
        return !dag_waits++ ? 774 : 0;
    }
    assert(event == &fence && graph_live && fence == 2);
    return !waits++ ? 772 : 0;
}
int aclmdlRIDestroy(void *model) {
    assert(model == INSTANCE && graph_live && waits == 2 && fence == -1);
    if (!releases++) return 773;
    graph_live = 0;
    return 0;
}

int aclInit(void *path) {
    assert(!path);
    return references++ ? 100002 : 0;
}

int aclFinalizeReference(void *remaining) {
    assert(!remaining && references > 0);
    --references;
    return 0;
}

static size_t stack_size, fifo_size;
static int device_calls;
int aclrtSetDevice(int device) { ++device_calls; return device == 1 ? 0 : 397; }
int aclrtGetCurrentContext(void **context) {
    assert(references && device_calls);
    *context = &device_calls;
    return 0;
}
int aclrtSetCurrentContext(void *context) {
    assert(references && context == &device_calls);
    return 0;
}
int aclrtDeviceSetLimit(int limit, size_t bytes) {
    assert(references == 1 && !device_calls);
    if (bytes == 333) return 411;
    if (limit == 0) stack_size = bytes;
    else if (limit == 4) fifo_size = bytes;
    else assert(0);
    return 0;
}
int aclrtDeviceGetLimit(int limit, size_t *value) {
    assert(references > 0 && device_calls);
    assert(limit == 0 || limit == 4);
    *value = limit == 0 ? stack_size : fifo_size;
    return 0;
}
int aclrtDeviceGetPCIBusId(int32_t device, char *id, int32_t len) {
    assert(len >= 13 && references > 0);
    if (!device) return 518;
    if (device == 2) { memcpy(id, "short", 6); return 0; }
    memcpy(id,"000a:bd:0f.1",13);
    return 0;
}
int aclrtDeviceGetByPCIBusId(const char *id, int32_t *device) {
    if (!strcmp(id,"0000:3e:00.1")) *device = 0;
    else if (!strcmp(id,"000a:bd:0f.0")) *device = 2;
    else if (!strcmp(id,"000a:bd:0f.1")) *device = 1;
    else return 512;
    return 0;
}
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
// Fixed addresses make it possible to check every argument, including a
// mapped device address distinct from the host allocation.
#define HOST_BASE ((void *)(uintptr_t)0x100000000ull)
#define HOST_MAP ((void *)(uintptr_t)0x300000000ull)
#define DEVICE_BASE ((void *)(uintptr_t)0x500000000ull)
#define MANAGED_BASE ((void *)(uintptr_t)0x700000000ull)
#define PLAIN_BASE ((void *)(uintptr_t)0x900000000ull)
static int mapped_active, fail_unmap, fail_free;
static uint64_t host_bytes;

int aclrtMallocHost(void **ptr, size_t bytes) {
    assert(!host_bytes && !mapped_active);
    host_bytes = bytes;
    *ptr = HOST_BASE;
    return 0;
}
int aclrtHostRegisterV2(void *ptr, uint64_t size, uint32_t flag) {
    assert(!mapped_active);
    if (ptr == PLAIN_BASE) {
        assert(flag == 0x1000000aU && size == 4096);
    } else {
        assert(ptr == HOST_BASE && host_bytes == size && flag == 2);
        if (size == 16) return 9001;
    }
    mapped_active = 1;
    return 0;
}
int aclrtHostGetDevicePointer(void *host, void **alias, uint32_t flag) {
    assert(mapped_active && !flag && (host == HOST_BASE || host == PLAIN_BASE));
    if (host_bytes == 32 || host_bytes == 48) return 9002;
    *alias = HOST_MAP;
    return 0;
}
int aclrtHostUnregister(void *ptr) {
    assert(mapped_active && (ptr == HOST_BASE || ptr == PLAIN_BASE));
    if ((host_bytes == 48 || host_bytes == 64) && !fail_unmap) {
        fail_unmap = 1;
        return 9003;
    }
    fail_unmap = 0;
    mapped_active = 0;
    return 0;
}
int aclrtFreeHost(void *ptr) {
    assert(!mapped_active && ptr == HOST_BASE && host_bytes);
    if (host_bytes == 64 && !fail_free++) return 9004;
    host_bytes = 0;
    return 0;
}
struct attr { uint32_t id; int type; uint32_t page_size, reserved[4]; };
int aclrtPointerGetAttributes(const void *ptr, struct attr *attr) {
    *attr = (struct attr){1, 0, 4096, {0, 0, 0, 9}};
    if (ptr == DEVICE_BASE || ptr == ipc_storage || ptr == ipc_storage+1 || ptr == shared_pool) attr->type = 1;
    else if (ptr == PLAIN_BASE) attr->type = 2;
    else if (ptr == MANAGED_BASE) attr->type = 3;
    else if (ptr != HOST_BASE) return 9005;
    return 0;
}
int aclrtMemAllocManaged(void **ptr, uint64_t bytes, uint32_t flags) {
    assert(bytes == (1ULL << 32) + 512 && flags == 1);
    *ptr = MANAGED_BASE;
    return 0;
}
struct uvm_location { int type, id; };
#define UVM_SIZE (1ULL << 32)
int aclrtMemManagedAdvise(const void *ptr, uint64_t bytes, int kind, struct uvm_location loc) {
    static int expected;
    assert(ptr == MANAGED_BASE && bytes == UVM_SIZE && kind == expected && kind <= 5);
    ++expected;
    if (kind == 2 || kind >= 4) assert(loc.type == 1 && loc.id == 7);
    return 0;
}
int aclrtMemManagedPrefetchAsync(const void *ptr, size_t size, struct uvm_location loc,
                                  uint32_t flags, void *s) {
    assert(ptr == MANAGED_BASE && size == UVM_SIZE && flags == 0 && (uintptr_t)s == 2);
    assert(loc.type == 1 && loc.id == 7);
    return 0;
}
int aclrtMemManagedGetAttr(int attr, const void *ptr, size_t size, void *data, size_t data_size) {
    assert(ptr == MANAGED_BASE && size == UVM_SIZE && data_size == 4 && attr == 5);
    *(int *)data = 7;
    return 0;
}
int aclrtMemManagedGetAttrs(int *attrs, size_t n, const void *ptr, size_t size, void **data, size_t *sizes) {
    assert(ptr == MANAGED_BASE && size == UVM_SIZE && n == 2);
    assert(attrs[0] == 4 && attrs[1] == 5 && sizes[0] == 4 && sizes[1] == 4);
    *(int *)data[0] = 1;
    *(int *)data[1] = 7;
    return 0;
}
static int inferred(void *dst, const void *src, int kind) {
    int to = dst == DEVICE_BASE || dst == MANAGED_BASE;
    int from = src == DEVICE_BASE || src == MANAGED_BASE;
    assert(kind == to + from * 2);
    return 0;
}
int aclrtMemcpy(void *dst, size_t capacity, const void *src, size_t bytes, int kind) {
    if (image_storage && dst==image_storage) {
        assert(kind==1 && capacity==104 && bytes==104);
        uint64_t head[2];
        int dims[6];
        memcpy(head,src,16);
        memcpy(dims,(const char*)src+16,24);
        assert(head[0]==(uintptr_t)array_storage && head[1]==16);
        assert(dims[0]==4 && dims[1]==4 && dims[2]==4 && dims[3]==4);
        assert(dims[4]==2 && dims[5]==32);
        if (!image_copy++) return 979;
        memcpy(dst,src,bytes);
        return 0;
    }
    if (bytes == 12 && capacity == 12) return inferred(dst, src, kind);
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
    if (bytes == 12 && capacity == 12 && (uintptr_t)s == 1) return inferred(dst, src, kind);
    assert((uintptr_t)s == 2 && (uintptr_t)dst == 2 && (uintptr_t)src == 1);
    assert(peer && kind == 3 && capacity == bytes && bytes == (1ULL << 33) + 9);
    ++peer_async;
    return 0;
}
int aclrtGetDeviceCount(uint32_t *count) { assert(references > 0); *count = 2; return 0; }
int aclrtResetDevice(int device) {
    assert(device == 1 && (shared_imports ? shared_closes == 2 : ipc_destroyed == 2));
    ++finished;
    return 0;
}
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
static int batch_runs, broadcast_runs;

void *aclCreateTensor(int64_t *shape, uint64_t rank, int type, int64_t *strides, int64_t offset,
                      int format, int64_t *storage, uint64_t storage_rank, void *data) {
    if (rank == 4) {
        assert(storage_rank == 4 && format == 2 && !offset && live < 3);
        // After the success and fault probes, run NN, NT, TN and TT once
        // per storage type with the outer and inner broadcasts reversed.
        const int layout = broadcast_runs < 4 ? (broadcast_runs == 1 ? 3 : 0)
                                              : (broadcast_runs - 4) % 4;
        const int t = (live == 0 && (layout & 2)) || (live == 1 && (layout & 1));
        assert(type == (broadcast_runs < 8 ? 0 : broadcast_runs < 12 ? 1 : 27));
        assert(storage[0] == shape[0] && storage[1] == shape[1]);
        assert(storage[2] == shape[2+t] && storage[3] == shape[3-t]);
        assert(strides[0] == shape[1]*shape[2]*shape[3] && strides[1] == shape[2]*shape[3]);
        assert(strides[2+t] == storage[3] && strides[3-t] == 1);
        tensor *desc = malloc(sizeof(*desc));
        *desc = (tensor){shape, strides, data, type};
        ++live;
        return desc;
    }
    if (rank == 3) {
        assert(storage_rank == rank && format == 2 && !offset && type == 0 && live < 3);
        const int transpose = (live == 0 && batch_runs >= 4) ||
                              (live == 1 && (batch_runs == 1 || batch_runs == 5));
        assert(strides[0] == shape[1]*shape[2] && storage[0] == shape[0]);
        assert(storage[1] == shape[1+transpose] && storage[2] == shape[2-transpose]);
        assert(strides[1+transpose] == storage[2] && strides[2-transpose] == 1);
        tensor *t = malloc(sizeof(*t));
        *t = (tensor){shape,strides,data,type};
        ++live;
        return t;
    }
    assert(rank == 2 && storage_rank == 2 && format == 2 && !offset);
    assert(type == (runs < 6 ? 0 : runs == 6 ? 1 : 27));
    int transposed = (live == 0 && (runs == 4 || runs == 5)) ||
                     (live == 1 && (runs == 3 || runs == 5 || runs == 6));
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
    if (graph_storage) {
        assert(flags == 1 && mem_event == 0 && dag_event == 3);
        mem_event = 1;
        *e = &mem_event;
        return 0;
    }
    if (!graph_live && releases == 2 && !dag_event) {
        assert(flags == 1);
        dag_event = 1;
        *e = &dag_event;
        return 0;
    }
    if (graph_live) {
        assert(flags == 1 && !fence);
        *e = &fence;
        return 0;
    }
    assert(flags == (event_flags ? 9 : 1));
    *e = &event_flags;
    event_flags = flags;
    return 0;
}
int aclrtDestroyEvent(void *e) {
    if (e == &ipc_export || e == &ipc_opened) {
        assert(ipc_opened && ipc_destroyed < 2);
        ++ipc_destroyed;
        return 0;
    }
    if (e == &mem_event) {
        assert(mem_event == 3 && mem_fences == 2);
        mem_event = 4;
        return 0;
    }
    if (e == &dag_event) {
        assert(dag_event == 2 && dag_waits == 1);
        dag_event = 3;
        return 0;
    }
    if (e == &fence) {
        assert(graph_live && waits == 2 && fence == 2);
        fence = -1;
    } else assert(e == &event_flags);
    return 0;
}
int aclrtMalloc(void **ptr, size_t size, int policy) {
    if (size == sizeof(shared_pool)) {
        assert(policy == 2 && !shared_releases);
        *ptr = shared_pool;
        return 0;
    }
    if (size == sizeof(ipc_storage)) {
        assert(policy == 2 && !ipc_freed);
        *ptr = ipc_storage;
        return 0;
    }
    if (size==104) {
        assert(array_storage && !image_storage && policy==2);
        image_storage=*ptr=malloc(size);
        return 0;
    }
    if (size == 320) {
        assert(!graph_storage && policy == 2);
        ++mem_allocs;
        graph_storage = *ptr = malloc(size);
        return 0;
    }
    if (size == 256) {
        assert(!array_storage && policy == 2);
        array_storage = *ptr = malloc(size);
        return 0;
    }
    assert(policy == 2 && size == 192 && !workspace);
    if (!runs) ++pool_allocations;
    workspace = *ptr = malloc(size);
    return 0;
}
int aclrtFree(void *ptr) {
    if (ptr == shared_pool) {
        assert(!shared_imports && shared_grants == 2 && shared_closes == 2 && !shared_releases);
        shared_releases++;
        return 0;
    }
    if (ptr == ipc_storage) {
        assert(ipc_closed == 4 && !ipc_freed++);
        return 0;
    }
    if (image_storage && ptr==image_storage) {
        if (image_frees++==1) return 981;
        free(ptr);
        image_storage=NULL;
        return 0;
    }
    if (graph_storage && ptr == graph_storage) {
        assert(mem_event == 4 && mem_fences == 2);
        if (!(mem_releases++ % 2)) return 792;
        free(ptr);
        graph_storage = NULL;
        return 0;
    }
    if (array_storage && ptr == array_storage) {
        if (!array_frees++) return 978;
        free(ptr);
        array_storage = NULL;
        return 0;
    }
    if (ptr == MANAGED_BASE) return 0;
    assert(ptr == workspace && synced);
    if (!runs && pool_allocations == 2 && !pool_failed++) return 782;
    free(ptr);
    workspace = NULL;
    return 0;
}
int aclrtSynchronizeDevice(void) {
    if (image_storage) return image_fences++ ? 0 : 980;
    assert(array_storage);
    return array_fences++ ? 0 : 977;
}
int aclrtLaunchHostFunc(void *s, void (*fn)(void *), void *args) {
    assert(s == &stream && active && fn);
    if (!args) return 783;
    fn(args);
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
    assert(s == &stream && active && synced && !graph_live && !capturing);
    active = 0;
    return 0;
}
int aclrtMemsetD32Async(void *dst, size_t cap, uint32_t value, size_t n, void *s) {
    if (graph_storage && dst == graph_storage) {
        assert(active && s == &stream && n == 1 && cap == 4 && mem_event == mem_attempts+1);
        if (!mem_attempts++) {
            assert(value == 0xdeadbeefU);
            return 790;
        }
        assert(value == 0x12345678U);
        *(uint32_t*)dst = value;
        return 0;
    }
    assert(dag_event == 1 && n == 1 && cap == 4 && s == &stream && active);
    ++dag_words;
    if (value == 0xdeadbeef) return 775;
    assert(value == 0x12341234u);
    *(uint32_t *)dst = value;
    return 0;
}
int aclrtMemsetAsync(void *dst, size_t cap, int value, size_t bytes, void *s) {
    if (dag_event == 1) {
        assert(bytes == 1 && cap == 1 && s == &stream && active);
        assert(value == (dag_bytes % 2 ? 0x12 : 0x34));
        ++dag_bytes;
        memset(dst,value,bytes);
        return 0;
    }
    assert(cap == (runs == 6 ? 32 : 16) && value == 0 && bytes == cap && s == &stream && active && synced);
    memset(dst, value, bytes);
    return 0;
}
int aclnnMatmulGetWorkspaceSize(tensor *a, tensor *b, tensor *c, int8_t math, uint64_t *bytes, void **e) {
    assert(active && live == 3 && !math && !workspace);
    if (broadcast_runs < 4) {
        assert(a->shape[0] == 2 && a->shape[1] == 1 && a->shape[2] == 1 && a->shape[3] == 3);
        assert(b->shape[0] == 1 && b->shape[1] == 2 && b->shape[2] == 3 && b->shape[3] == 2);
        assert(c->shape[0] == 2 && c->shape[1] == 2 && c->shape[2] == 1 && c->shape[3] == 2);
    } else {
        assert(a->shape[0] == 1 && a->shape[1] == 3 && a->shape[2] == 2 && a->shape[3] == 3);
        assert(b->shape[0] == 2 && b->shape[1] == 1 && b->shape[2] == 3 && b->shape[3] == 2);
        assert(c->shape[0] == 2 && c->shape[1] == 3 && c->shape[2] == 2 && c->shape[3] == 2);
    }
    if (++broadcast_runs == 3) return 872;
    executor.a = a; executor.b = b; executor.c = c;
    *bytes = broadcast_runs == 2 ? 0 : 192;
    *e = &executor;
    return 0;
}
int aclnnMatmul(void *w, uint64_t bytes, void *e, void *s) {
    assert(active && s == &stream && e == &executor && w == workspace);
    assert(bytes == (broadcast_runs == 2 ? 0 : 192));
    synced = 0;
    if (broadcast_runs == 4) return 873;
    const tensor *a = executor.a, *b = executor.b, *c = executor.c;
    if (broadcast_runs > 4) {
        // Each row of A is one-hot. Copy the selected lane of B without
        // approximating CANN's reduction precision or its rounding policy.
        const size_t width = a->dtype == 0 ? 4 : 2;
        const uint32_t one = a->dtype == 0 ? 0x3f800000 : a->dtype == 1 ? 0x3c00 : 0x3f80;
        for (int i=0;i<2;i++) for (int j=0;j<3;j++) for (int row=0;row<2;row++) {
            int selected = -1;
            for (int k=0;k<3;k++) {
                uint32_t bits = 0;
                int x = j*a->strides[1] + row*a->strides[2] + k*a->strides[3];
                memcpy(&bits,(char *)a->data + x*width,width);
                if (!bits) continue;
                assert(bits == one && selected == -1);
                selected = k;
            }
            assert(selected >= 0);
            for (int col=0;col<2;col++) {
                int y = i*b->strides[0] + selected*b->strides[2] + col*b->strides[3];
                int z = i*c->strides[0] + j*c->strides[1] + row*c->strides[2] + col*c->strides[3];
                memcpy((char *)c->data + z*width,(char *)b->data + y*width,width);
            }
        }
        return 0;
    }
    for (int i=0;i<2;i++) for (int j=0;j<2;j++) for (int n=0;n<2;n++) {
        float acc = 0;
        for (int k=0;k<3;k++)
            acc += a->data[i*a->strides[0]+k*a->strides[3]] *
                   b->data[j*b->strides[1]+k*b->strides[2]+n*b->strides[3]];
        c->data[i*c->strides[0]+j*c->strides[1]+n] = acc;
    }
    return 0;
}
int aclnnBatchMatMulGetWorkspaceSize(tensor *a, tensor *b, tensor *c, int8_t math, uint64_t *bytes, void **e) {
    const int rows = batch_runs >= 4 ? 2 : 1;
    assert(a->shape[0] == (batch_runs == 0 || batch_runs >= 4 ? 1 : 2) &&
           a->shape[1] == rows && a->shape[2] == 3);
    assert(b->shape[0] == (batch_runs == 1 ? 1 : 2) && b->shape[1] == 3 && b->shape[2] == 2);
    assert(c->shape[0] == 2 && c->shape[1] == rows && c->shape[2] == 2 && !math && active && live == 3);
    if (++batch_runs == 4) return 871;
    executor.a = a; executor.b = b; executor.c = c;
    *e = &executor;
    *bytes = batch_runs == 2 ? 0 : 192;
    return 0;
}
int aclnnBatchMatMul(void *w, uint64_t bytes, void *e, void *s) {
    assert(w == workspace && bytes == (batch_runs == 2 ? 0 : 192) && e == &executor && s == &stream && active);
    const tensor *a = executor.a, *b = executor.b;
    for (int i=0;i<2;i++) for (int r=0;r<a->shape[1];r++) for (int j=0;j<2;j++) {
        float acc = 0;
        for (int k=0;k<3;k++)
            acc += a->data[(i%a->shape[0])*a->strides[0]+r*a->strides[1]+k*a->strides[2]] *
                   b->data[(i%b->shape[0])*b->strides[0]+k*b->strides[1]+j*b->strides[2]];
        executor.c->data[i*executor.c->strides[0]+r*executor.c->strides[1]+j] = acc;
    }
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
    if (runs > 6) {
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
            value += executor.a->data[i * executor.a->strides[0] + k * executor.a->strides[1]] * executor.b->data[k * executor.b->strides[0] + j * executor.b->strides[1]];
        executor.c->data[i * 4 + j] = value;
    }
    return 0;
}

__attribute__((destructor)) static void verify_cleanup(void) {
    if (shared_imports) {
        assert(shared_imports == 1 && shared_closes == 2 && !shared_releases && !references && finished == 1);
        return;
    }
    assert(shared_grants == 2 && shared_releases == 1);
    assert(!peer && peer_copies == 5 && peer_async == 1 && peer_planes == 2);
    assert(configured == 2 && event_flags == 9);
    assert(!live && runs == 8 && batch_runs == 6 && broadcast_runs == 16 && !workspace && !active && synced);
    assert(!references && finished == 2 && copies == 2 && async_copies == 2);
    assert(!array_storage && array_fences == 3 && array_frees == 2);
    assert(!image_storage && image_copy==2 && image_fences==3 && image_frees==3);
    assert(pool_allocations == 2 && pool_failed == 2);
    assert(!graph_storage && mem_attempts == 2 && mem_allocs == 2 && mem_releases == 4);
}
