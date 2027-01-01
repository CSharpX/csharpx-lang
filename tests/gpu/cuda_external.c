// No OS or GPU objects are created here. Force handle widths, array stride,
// union layout and both generations of graph parameter structs through FFI.
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaGraph_t, *cudaGraphNode_t, *cudaGraphExec_t, *cudaStream_t;
typedef void *cudaArray_t, *cudaMipmappedArray_t, *cudaGraphicsResource_t;
typedef void *cudaExternalMemory_t, *cudaExternalSemaphore_t;
#define cudaSignalExternalSemaphoresAsync cudaSignalExternalSemaphoresAsync_v2
#define cudaWaitExternalSemaphoresAsync cudaWaitExternalSemaphoresAsync_v2
union os_handle { int fd; struct { void *handle; const void *name; } win32; };
struct cudaExternalMemoryHandleDesc { int type; union os_handle handle; uint64_t size; unsigned flags; };
struct cudaExternalMemoryBufferDesc { uint64_t offset, size; unsigned flags; };
struct cudaExternalMemoryMipmappedArrayDesc {
    uint64_t offset;
    struct { int x,y,z,w,f; } formatDesc;
    struct { size_t width,height,depth; } extent;
    unsigned flags,numLevels;
};
struct cudaExternalSemaphoreHandleDesc { int type; union os_handle handle; unsigned flags; };
struct cudaExternalSemaphoreSignalParams {
    struct { struct { uint64_t value; } fence; void *nv; struct { uint64_t key; } keyedMutex;
             unsigned reserved[12]; } params;
    unsigned flags,reserved[16];
};
struct cudaExternalSemaphoreWaitParams {
    struct { struct { uint64_t value; } fence; void *nv; struct { uint64_t key; unsigned timeoutMs; } keyedMutex;
             unsigned reserved[10]; } params;
    unsigned flags,reserved[16];
};
#define NODE(Name) struct cudaExternalSemaphore##Name##NodeParams { \
    cudaExternalSemaphore_t *extSemArray; const struct cudaExternalSemaphore##Name##Params *paramsArray; \
    unsigned numExtSems; }
NODE(Signal);
NODE(Wait);
struct cudaGraphNodeParams {
    int type, reserved0[3];
    union { int64_t reserved1[29]; struct cudaExternalSemaphoreWaitNodeParams extSemWait; };
    int64_t reserved2;
};
#endif

#define P(i) ((void *)(uintptr_t)(0x100000000ULL+(i)))
#define N 0x300000040ULL
#define V 0xf0000000deadbeefULL

cudaError_t cudaImportExternalMemory(cudaExternalMemory_t *out, const struct cudaExternalMemoryHandleDesc *d) {
    assert(d->type==1 && d->handle.fd==31 && d->size==2*N && d->flags==1);
    *out=P(1);
    return 0;
}
cudaError_t cudaExternalMemoryGetMappedBuffer(void **p, cudaExternalMemory_t h, const struct cudaExternalMemoryBufferDesc *d) {
    assert(h==P(1) && d->offset==N && d->size==N && !d->flags);
    *p=P(2);
    return 0;
}
cudaError_t cudaExternalMemoryGetMappedMipmappedArray(cudaMipmappedArray_t *a, cudaExternalMemory_t h,
        const struct cudaExternalMemoryMipmappedArrayDesc *d) {
    assert(h==P(1) && d->offset==N && d->formatDesc.x==32 && d->formatDesc.f==2);
    assert(d->extent.width==31 && d->extent.height==67 && d->extent.depth==0 && d->numLevels==3 && !d->flags);
    *a=P(3);
    return 0;
}
cudaError_t cudaDestroyExternalMemory(cudaExternalMemory_t h) { assert(h==P(1)); return 0; }

cudaError_t cudaGraphicsResourceSetMapFlags(cudaGraphicsResource_t h, unsigned f) {
    assert(h==P(4) && f==2);
    return 0;
}
cudaError_t cudaGraphicsMapResources(int n,cudaGraphicsResource_t *r,cudaStream_t s) {
    assert(n==2 && r[0]==P(4) && r[1]==P(5) && !s);
    return 0;
}
cudaError_t cudaGraphicsResourceGetMappedPointer(void **p,size_t *n,cudaGraphicsResource_t h) {
    assert(h==P(4));
    *p=P(6); *n=N;
    return 0;
}
cudaError_t cudaGraphicsSubResourceGetMappedArray(cudaArray_t *a,cudaGraphicsResource_t h,unsigned i,unsigned l) {
    assert(h==P(5) && i==9 && l==2);
    *a=P(7);
    return 0;
}
cudaError_t cudaGraphicsResourceGetMappedMipmappedArray(cudaMipmappedArray_t *a,cudaGraphicsResource_t h) {
    assert(h==P(5));
    *a=P(8);
    return 0;
}
cudaError_t cudaGraphicsUnmapResources(int n,cudaGraphicsResource_t *r,cudaStream_t s) {
    assert(n==2 && r[0]==P(4) && r[1]==P(5) && s==P(9));
    return 0;
}
cudaError_t cudaGraphicsUnregisterResource(cudaGraphicsResource_t h) { assert(h==P(4) || h==P(5)); return 0; }

cudaError_t cudaImportExternalSemaphore(cudaExternalSemaphore_t *out,const struct cudaExternalSemaphoreHandleDesc *d) {
    assert(!d->flags);
    if (d->type==9) {
        assert(d->handle.fd==17);
        *out=P(10);
    } else {
        assert(d->type==7 && !d->handle.win32.handle && d->handle.win32.name==P(15));
        *out=P(11);
    }
    return 0;
}
cudaError_t cudaSignalExternalSemaphoresAsync(const cudaExternalSemaphore_t *h,
        const struct cudaExternalSemaphoreSignalParams *p,unsigned n,cudaStream_t s) {
    assert(n==2 && h[0]==P(10) && h[1]==P(11) && s==P(9));
    assert(p[0].params.fence.value==V && p[1].params.keyedMutex.key==N && !p[1].flags);
    assert(p[0].params.reserved[11]==0 && p[1].reserved[15]==0);
    return 0;
}
cudaError_t cudaWaitExternalSemaphoresAsync(const cudaExternalSemaphore_t *h,
        const struct cudaExternalSemaphoreWaitParams *p,unsigned n,cudaStream_t s) {
    assert(n==2 && h[0]==P(10) && h[1]==P(11) && !s);
    assert(p[0].params.fence.value==V && p[1].params.keyedMutex.key==N && !p[1].flags);
    assert(p[1].params.keyedMutex.timeoutMs==0xf0000040U && !p[1].reserved[15] && !p[1].params.reserved[9]);
    return 0;
}
cudaError_t cudaDestroyExternalSemaphore(cudaExternalSemaphore_t h) { assert(h==P(10) || h==P(11)); return 0; }

static struct cudaExternalSemaphoreSignalNodeParams savedSignal;
cudaError_t cudaGraphAddExternalSemaphoresSignalNode(cudaGraphNode_t *out, cudaGraph_t g,
        const cudaGraphNode_t *dep,size_t n,const struct cudaExternalSemaphoreSignalNodeParams *p) {
    assert(g==P(12) && !dep && !n);
    cudaSignalExternalSemaphoresAsync(p->extSemArray,p->paramsArray,p->numExtSems,P(9));
    savedSignal=*p;
    *out=P(20);
    return 0;
}
cudaError_t cudaGraphExternalSemaphoresSignalNodeGetParams(cudaGraphNode_t h,
        struct cudaExternalSemaphoreSignalNodeParams *out) {
    assert(h==P(20));
    *out=savedSignal;
    return 0;
}
cudaError_t cudaGraphExternalSemaphoresSignalNodeSetParams(cudaGraphNode_t h,
        const struct cudaExternalSemaphoreSignalNodeParams *p) {
    assert(h==P(20) && p->numExtSems==1 && p->extSemArray==savedSignal.extSemArray);
    assert(p->paramsArray[0].params.fence.value==V+1);
    return 0;
}
cudaError_t cudaGraphExecExternalSemaphoresSignalNodeSetParams(cudaGraphExec_t g,cudaGraphNode_t h,
        const struct cudaExternalSemaphoreSignalNodeParams *p) {
    assert(g==P(13) && h==P(20) && p->numExtSems==2 && p->extSemArray==savedSignal.extSemArray);
    assert(p->paramsArray[0].params.fence.value==V+2);
    return (cudaError_t)0;
}

static struct cudaExternalSemaphoreWaitNodeParams savedWait;
cudaError_t cudaGraphAddExternalSemaphoresWaitNode(cudaGraphNode_t *out, cudaGraph_t g,
        const cudaGraphNode_t *dep,size_t n,const struct cudaExternalSemaphoreWaitNodeParams *p) {
    assert(g==P(12) && !dep && !n);
    cudaWaitExternalSemaphoresAsync(p->extSemArray,p->paramsArray,p->numExtSems,NULL);
    savedWait=*p;
    *out=P(21);
    return 0;
}
cudaError_t cudaGraphExternalSemaphoresWaitNodeGetParams(cudaGraphNode_t h,
        struct cudaExternalSemaphoreWaitNodeParams *out) {
    assert(h==P(21));
    *out=savedWait;
    return 0;
}
cudaError_t cudaGraphExternalSemaphoresWaitNodeSetParams(cudaGraphNode_t h,
        const struct cudaExternalSemaphoreWaitNodeParams *p) {
    assert(h==P(21) && p->numExtSems==1 && p->extSemArray==savedWait.extSemArray);
    assert(p->paramsArray[0].params.fence.value==V+1);
    return 0;
}
cudaError_t cudaGraphExecExternalSemaphoresWaitNodeSetParams(cudaGraphExec_t g,cudaGraphNode_t h,
        const struct cudaExternalSemaphoreWaitNodeParams *p) {
    assert(g==P(13) && h==P(21) && p->numExtSems==2 && p->extSemArray==savedWait.extSemArray);
    assert(p->paramsArray[0].params.fence.value==V+2);
    return (cudaError_t)531;
}

cudaError_t cudaGraphAddNode(cudaGraphNode_t *out,cudaGraph_t g,const cudaGraphNode_t *dep,size_t n,
        struct cudaGraphNodeParams *p) {
    assert(g==P(12) && !dep && !n && p->type==9 && !p->reserved2);
    assert(p->extSemWait.numExtSems==2 && p->extSemWait.extSemArray==savedWait.extSemArray);
    assert(p->extSemWait.paramsArray[1].params.keyedMutex.timeoutMs==0xf0000040U);
    *out=P(22);
    return 0;
}
