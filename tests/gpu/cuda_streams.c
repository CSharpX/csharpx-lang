// Optional real header catches declaration drift even when no GPU is attached.
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaStream_t, *cudaEvent_t;
typedef void (*cudaHostFn_t)(void *);
typedef void (*cudaStreamCallback_t)(cudaStream_t, cudaError_t, void *);
#endif

#define STREAM ((cudaStream_t)(uintptr_t)0x100000003ull)
#define EVENT ((cudaEvent_t)(uintptr_t)0x100000004ull)
#define BUFFER ((void *)(uintptr_t)0x100000005ull)
cudaError_t cudaLaunchHostFunc(cudaStream_t stream, cudaHostFn_t fn, void *data) {
    assert(stream == STREAM && fn);
    if (!data) return 717;
    fn(data);
    return 0;
}
cudaError_t cudaStreamAddCallback(cudaStream_t stream, cudaStreamCallback_t fn, void *data, unsigned flags) {
    assert(stream == STREAM && fn && flags == 0 && data);
    fn(stream, (cudaError_t)719, data);
    return 0;
}
cudaError_t cudaDeviceGetStreamPriorityRange(int *low, int *high) {
    *low = 0;
    *high = -7;
    return 0;
}
cudaError_t cudaStreamCreateWithPriority(cudaStream_t *s, unsigned flags, int priority) {
    assert(flags == 1 && priority == -7);
    *s = STREAM;
    return 0;
}
cudaError_t cudaStreamCreateWithFlags(cudaStream_t *s, unsigned flags) {
    return cudaStreamCreateWithPriority(s, flags, -7);
}
cudaError_t cudaStreamGetFlags(cudaStream_t s, unsigned *flags) {
    assert(s == STREAM);
    *flags = 1;
    return 0;
}
cudaError_t cudaStreamGetPriority(cudaStream_t s, int *priority) {
    assert(s == STREAM);
    *priority = -7;
    return 0;
}
cudaError_t cudaStreamGetId(cudaStream_t s, unsigned long long *id) {
    assert(s == STREAM);
    *id = 0x8000000000000005ull;
    return 0;
}
cudaError_t cudaEventCreateWithFlags(cudaEvent_t *e, unsigned flags) {
    assert(flags == 3);
    *e = EVENT;
    return 0;
}
cudaError_t cudaEventRecordWithFlags(cudaEvent_t e, cudaStream_t s, unsigned flags) {
    assert(e == EVENT && s == STREAM && flags == 1);
    return 0;
}
cudaError_t cudaHostAlloc(void **p, size_t size, unsigned flags) {
    assert(size == 0x100000001ull && flags == 5);
    *p = BUFFER;
    return 0;
}
cudaError_t cudaMallocAsync(void **p, size_t size, cudaStream_t s) {
    assert(size == 0x200000001ull && s == STREAM);
    *p = BUFFER;
    return 0;
}
cudaError_t cudaFreeAsync(void *p, cudaStream_t s) {
    assert(p == BUFFER && s == STREAM);
    return (cudaError_t)997;
}

#ifndef CSXX_TEST_CUDA_HEADERS
typedef int cudaStreamAttrID, cudaKernelNodeAttrID;
typedef void *cudaGraphNode_t;
typedef union {
    char pad[64];
    struct { void *base_ptr; size_t num_bytes; float hitRatio; int hitProp, missProp; } accessPolicyWindow;
    struct { unsigned x, y, z; } clusterDim;
    struct { int deviceUpdatable; void *devNode; } deviceUpdatableKernelNode;
    int priority;
} cudaStreamAttrValue;
typedef cudaStreamAttrValue cudaKernelNodeAttrValue;
#endif

#define DEST ((cudaStream_t)(uintptr_t)0x200000003ull)
#define SRC_NODE ((cudaGraphNode_t)(uintptr_t)0x300000001ull)
#define DST_NODE ((cudaGraphNode_t)(uintptr_t)0x400000002ull)
cudaError_t cudaStreamSetAttribute(cudaStream_t s, cudaStreamAttrID attr, const cudaStreamAttrValue *in) {
    assert(s == STREAM && attr == 1 && in->accessPolicyWindow.base_ptr == BUFFER);
    assert(in->accessPolicyWindow.num_bytes == 0x200000007ull && in->accessPolicyWindow.hitRatio == 0.75f);
    assert(in->accessPolicyWindow.hitProp == 2 && in->accessPolicyWindow.missProp == 1);
    return 0;
}
cudaError_t cudaStreamGetAttribute(cudaStream_t s, cudaStreamAttrID attr, cudaStreamAttrValue *out) {
    assert(s == STREAM && attr == 8 && out);
    out->priority = -9;
    out->pad[63] = 81;
    return 0;
}
cudaError_t cudaStreamCopyAttributes(cudaStream_t dst, cudaStream_t src) {
    assert(dst == DEST && src == STREAM);
    return 0;
}
cudaError_t cudaStreamAttachMemAsync(cudaStream_t s, void *ptr, size_t length, unsigned flags) {
    assert(s == STREAM && ptr == BUFFER);
    if (length == 0) { assert(flags == 4); return 0; }
    assert(length == 0x200000005ull && flags == 2);
    return 750;
}
cudaError_t cudaGraphKernelNodeGetAttribute(cudaGraphNode_t node, cudaKernelNodeAttrID attr,
                                           cudaKernelNodeAttrValue *out) {
    assert(node == SRC_NODE && attr == 13 && out);
    out->deviceUpdatableKernelNode.deviceUpdatable = 1;
    out->deviceUpdatableKernelNode.devNode = (void *)(uintptr_t)0x500000003ull;
    return 0;
}
cudaError_t cudaGraphKernelNodeSetAttribute(cudaGraphNode_t node, cudaKernelNodeAttrID attr,
                                           const cudaKernelNodeAttrValue *in) {
    assert(node == DST_NODE && attr == 4 && in->clusterDim.x == 3);
    assert(in->clusterDim.y == 2 && in->clusterDim.z == 1 && in->pad[63] == 127);
    return 0;
}
cudaError_t cudaGraphKernelNodeCopyAttributes(cudaGraphNode_t src, cudaGraphNode_t dst) {
    assert(src == SRC_NODE && dst == DST_NODE);
    return 0;
}
