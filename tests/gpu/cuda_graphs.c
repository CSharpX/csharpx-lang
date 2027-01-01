// CUDA 12.6 graph ABI. Compile with the real headers when supplied.
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaUserObject_t;
typedef void (*cudaHostFn_t)(void *);
typedef void *cudaStream_t, *cudaGraph_t, *cudaGraphExec_t, *cudaGraphNode_t;
typedef struct { unsigned char bytes[8]; } cudaGraphEdgeData;
enum cudaStreamCaptureMode { cudaStreamCaptureModeGlobal, cudaStreamCaptureModeThreadLocal, cudaStreamCaptureModeRelaxed };
enum cudaStreamCaptureStatus { cudaStreamCaptureStatusNone, cudaStreamCaptureStatusActive, cudaStreamCaptureStatusInvalidated };
#endif

#define S ((cudaStream_t)(uintptr_t)0x100000004ULL)
#define G ((cudaGraph_t)(uintptr_t)0x100000005ULL)
#define E ((cudaGraphExec_t)(uintptr_t)0x100000006ULL)
#define U ((cudaUserObject_t)(uintptr_t)0x200000009ULL)
#define UID 0x8000000000000001ULL
static int capturing, alive, ready, launches;
static cudaGraphNode_t nodes[1];
static cudaGraphEdgeData edges[1];

static cudaHostFn_t cleanup;
static void *payload;
cudaError_t cudaUserObjectCreate(cudaUserObject_t *obj, void *ptr, cudaHostFn_t destroy, unsigned count, unsigned flags) {
    assert(ptr == S && destroy && count == 0x7fffffffU && flags == 1);
    *obj = U;
    cleanup = destroy;
    payload = ptr;
    return 0;
}
cudaError_t cudaUserObjectRetain(cudaUserObject_t obj, unsigned count) {
    assert(obj == U && count == 1);
    return 0;
}
cudaError_t cudaUserObjectRelease(cudaUserObject_t obj, unsigned count) {
    assert(obj == U && count == 0x7fffffffU);
    cleanup(payload);
    return 0;
}
cudaError_t cudaGraphRetainUserObject(cudaGraph_t g, cudaUserObject_t obj, unsigned count, unsigned flags) {
    assert(g == G && obj == U && count == 1 && flags == 1);
    return 0;
}
cudaError_t cudaGraphReleaseUserObject(cudaGraph_t g, cudaUserObject_t obj, unsigned count) {
    assert(g == G && obj == U && count == 1);
    return 0;
}
cudaError_t cudaStreamBeginCapture(cudaStream_t s, enum cudaStreamCaptureMode mode) {
    assert(s == S && mode == cudaStreamCaptureModeThreadLocal && !capturing);
    capturing = 1;
    return 0;
}
cudaError_t cudaThreadExchangeStreamCaptureMode(enum cudaStreamCaptureMode *mode) {
    assert(*mode == cudaStreamCaptureModeRelaxed);
    *mode = cudaStreamCaptureModeThreadLocal;
    return 0;
}
cudaError_t cudaStreamIsCapturing(cudaStream_t s, enum cudaStreamCaptureStatus *status) {
    assert(s == S);
    *status = capturing ? cudaStreamCaptureStatusActive : cudaStreamCaptureStatusNone;
    return 0;
}
cudaError_t cudaStreamGetCaptureInfo_v2(cudaStream_t s, enum cudaStreamCaptureStatus *status,
        unsigned long long *id, cudaGraph_t *graph, const cudaGraphNode_t **deps, size_t *count) {
    assert(s == S && capturing);
    *id = UID;
    *graph = G;
    *deps = nodes;
    *count = 0x100000007ULL;
    return cudaStreamIsCapturing(s, status);
}
cudaError_t cudaStreamGetCaptureInfo_v3(cudaStream_t s, enum cudaStreamCaptureStatus *status,
        unsigned long long *id, cudaGraph_t *graph, const cudaGraphNode_t **deps,
        const cudaGraphEdgeData **data, size_t *count) {
    *data = edges;
    return cudaStreamGetCaptureInfo_v2(s, status, id, graph, deps, count);
}
cudaError_t cudaStreamBeginCaptureToGraph(cudaStream_t s, cudaGraph_t graph,
        const cudaGraphNode_t *deps, const cudaGraphEdgeData *data, size_t count,
        enum cudaStreamCaptureMode mode) {
    assert(s == S && graph == G && deps == nodes && data == edges && count == 0x100000007ULL);
    assert(!capturing && mode == cudaStreamCaptureModeRelaxed);
    capturing = 1;
    return 0;
}
cudaError_t cudaStreamUpdateCaptureDependencies(cudaStream_t s, cudaGraphNode_t *deps, size_t n, unsigned flags) {
    assert(s == S && deps == nodes && n == 0x100000007ULL && flags == 0 && capturing);
    return 0;
}
cudaError_t cudaStreamUpdateCaptureDependencies_v2(cudaStream_t s, cudaGraphNode_t *deps,
        const cudaGraphEdgeData *data, size_t count, unsigned flags) {
    assert(s == S && deps == nodes && data == edges && count == 0x100000007ULL && capturing);
    return flags == 1 ? 0 : 401;
}
cudaError_t cudaStreamEndCapture(cudaStream_t s, cudaGraph_t *graph) {
    assert(s == S && capturing);
    capturing = 0;
    *graph = G;
    alive = 1;
    return 0;
}
cudaError_t cudaGraphInstantiate(cudaGraphExec_t *exec, cudaGraph_t graph, unsigned long long flags) {
    assert(graph == G && alive && !flags);
    *exec = E;
    return 0;
}
cudaError_t cudaGraphInstantiateWithFlags(cudaGraphExec_t *exec, cudaGraph_t graph, unsigned long long flags) {
    assert(graph == G && alive && flags == UID);
    *exec = 0;
    return (cudaError_t)701;
}
cudaError_t cudaGraphExecGetFlags(cudaGraphExec_t exec, unsigned long long *flags) {
    assert(exec == E);
    *flags = UID;
    return 0;
}
cudaError_t cudaGraphDestroy(cudaGraph_t graph) {
    assert(graph == G && alive);
    alive = 0;
    return 0;
}
cudaError_t cudaGraphUpload(cudaGraphExec_t exec, cudaStream_t s) {
    assert(exec == E && !alive && s == S);
    ready = 1;
    return 0;
}
cudaError_t cudaGraphLaunch(cudaGraphExec_t exec, cudaStream_t s) {
    assert(exec == E && !alive && ready && (launches ? !s : s == S));
    ++launches;
    return 0;
}
cudaError_t cudaGraphExecDestroy(cudaGraphExec_t exec) {
    assert(exec == E && !alive && ready && launches == 2);
    return (cudaError_t)915;
}
