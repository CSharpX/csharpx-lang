// CUDART node ABI probe. No GPU is required.
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaGraph_t, *cudaGraphExec_t, *cudaGraphNode_t, *cudaEvent_t;
typedef struct { unsigned long long flags; void *uploadStream; cudaGraphNode_t errNode_out; int result_out; } cudaGraphInstantiateParams;
typedef struct { int result; cudaGraphNode_t errorNode, errorFromNode; } cudaGraphExecUpdateResultInfo;
typedef struct { unsigned char from_port, to_port, type, reserved[5]; } cudaGraphEdgeData;
typedef struct { unsigned x,y,z; } dim3;
enum cudaGraphNodeType { cudaGraphNodeTypeKernel, cudaGraphNodeTypeMemcpy };
enum cudaMemcpyKind { cudaMemcpyDeviceToHost = 2 };
struct cudaKernelNodeParams {
    void *func;
    dim3 gridDim,blockDim;
    unsigned sharedMemBytes;
    void **kernelParams, **extra;
};
struct cudaMemsetParams { void *dst; size_t pitch; unsigned value, elementSize; size_t width,height; };
struct cudaHostNodeParams { void (*fn)(void *); void *userData; };
struct pos { size_t x,y,z; };
struct pitched { void *ptr; size_t pitch, xsize, ysize; };
struct cudaMemcpy3DParms {
    void *srcArray; struct pos srcPos; struct pitched srcPtr;
    void *dstArray; struct pos dstPos; struct pitched dstPtr;
    struct { size_t width,height,depth; } extent;
    enum cudaMemcpyKind kind;
};
struct cudaMemLocation { int type, id; };
struct cudaMemPoolProps {
    int allocType, handleTypes; struct cudaMemLocation location; void* win32SecurityAttributes;
    size_t maxSize; uint16_t usage; unsigned char reserved[54];
};
struct cudaMemAllocNodeParams {
    struct cudaMemPoolProps poolProps; const void *accessDescs;
    size_t accessDescCount, bytesize; void *dptr;
};
struct cudaGraphNodeParams {
    int type, reserved0[3];
    union {
        long long reserved1[29];
        struct cudaKernelNodeParams kernel;
        struct { int flags, reserved[3]; struct cudaMemcpy3DParms copyParams; } memcpy;
        struct cudaMemsetParams memset;
        struct { cudaEvent_t event; } eventWait;
        struct cudaMemAllocNodeParams alloc;
        struct { void *dptr; } free;
    };
    long long reserved2;
};
#endif

#define G ((cudaGraph_t)(uintptr_t)0x100000001ULL)
#define C ((cudaGraph_t)(uintptr_t)0x100000002ULL)
#define E ((cudaGraphExec_t)(uintptr_t)0x100000003ULL)
#define A ((cudaGraphNode_t)(uintptr_t)0x100000004ULL)
#define B ((cudaGraphNode_t)(uintptr_t)0x100000005ULL)
#define W ((size_t)0x100000009ULL)
#define EVT ((cudaEvent_t)(uintptr_t)0x10000000bULL)
#define SRC ((void *)(uintptr_t)0x200000003ULL)
#define DST ((void *)(uintptr_t)0x300000001ULL)

cudaError_t cudaGraphCreate(cudaGraph_t *out, unsigned flags) {
    assert(!flags); *out=G; return 0;
}
cudaError_t cudaGraphInstantiateWithParams(cudaGraphExec_t *out, cudaGraph_t g, cudaGraphInstantiateParams *p) {
    assert(g==G && p->flags==W && (void *)p->uploadStream==SRC);
    p->errNode_out=B; p->result_out=2; *out=E; return 0;
}
cudaError_t cudaGraphExecUpdate(cudaGraphExec_t e, cudaGraph_t g, cudaGraphExecUpdateResultInfo *info) {
    assert(e==E && g==C);
    info->result=2; info->errorNode=B; info->errorFromNode=A; return 910;
}
cudaError_t cudaGraphAddMemAllocNode(cudaGraphNode_t *out, cudaGraph_t g, const cudaGraphNode_t *deps,
                                      size_t count, struct cudaMemAllocNodeParams *p) {
    assert(g==G && *deps==A && count==W && p->poolProps.location.id==17);
    assert(p->accessDescs==SRC && p->accessDescCount==W && p->bytesize==W+7);
    p->dptr=DST;
    *out=B;
    return 0;
}
cudaError_t cudaGraphMemAllocNodeGetParams(cudaGraphNode_t node, struct cudaMemAllocNodeParams *out) {
    assert(node==B);
    memset(out,0,sizeof(*out));
    out->accessDescCount=W;
    out->bytesize=W+7;
    out->poolProps.location.id=17;
    out->dptr=DST;
    return 0;
}
cudaError_t cudaGraphAddMemFreeNode(cudaGraphNode_t *out, cudaGraph_t g, const cudaGraphNode_t *deps,
                                     size_t count, void *dptr) {
    assert(g==G && *deps==A && count==W && dptr==DST); *out=B; return 0;
}
cudaError_t cudaGraphMemFreeNodeGetParams(cudaGraphNode_t node, void *dptr_out) {
    assert(node==B); *(void **)dptr_out=DST; return 0;
}
cudaError_t cudaGraphAddNode(cudaGraphNode_t *out, cudaGraph_t g, const cudaGraphNode_t *deps,
                             size_t n, struct cudaGraphNodeParams *p) {
    if ((int)p->type==10) {
        assert(g==G && *deps==A && n==W && p->alloc.bytesize==W);
        assert(p->alloc.poolProps.location.id==17);
        p->alloc.dptr=DST;
        *out=B;
        return 0;
    }
    if ((int)p->type==11) {
        assert(g==G && *deps==A && n==W && p->free.dptr==DST);
        *out=B;
        return 0;
    }
    assert(g==G && *deps==A && n==W && p->type==0 && p->kernel.func==SRC);
    assert(p->kernel.gridDim.z==31 && p->kernel.sharedMemBytes==12 && (void *)p->kernel.kernelParams==DST);
    assert(!p->reserved0[0] && !p->reserved2);
    *out=B; return 0;
}
cudaError_t cudaGraphAddNode_v2(cudaGraphNode_t *out, cudaGraph_t g, const cudaGraphNode_t *deps,
                                const cudaGraphEdgeData *edge, size_t n, struct cudaGraphNodeParams *p) {
    assert(g==G && *deps==A && edge->type==1 && n==W && p->type==1);
    assert(!p->memcpy.flags && p->memcpy.copyParams.extent.width==W && p->memcpy.copyParams.dstPtr.ptr==DST);
    *out=B; return 0;
}
cudaError_t cudaGraphNodeSetParams(cudaGraphNode_t node, struct cudaGraphNodeParams *p) {
    assert(node==A && p->type==2 && p->memset.dst==DST && p->memset.width==W); return 0;
}
cudaError_t cudaGraphExecNodeSetParams(cudaGraphExec_t e, cudaGraphNode_t node, struct cudaGraphNodeParams *p) {
    assert(e==E && node==A && p->type==6 && p->eventWait.event==EVT); return 0;
}
cudaError_t cudaGraphClone(cudaGraph_t *out, cudaGraph_t g) {
    assert(g==G); *out=C; return 0;
}
cudaError_t cudaGraphDebugDotPrint(cudaGraph_t g, const char *path, unsigned flags) {
    assert(g==G && !strcmp(path,"★☀ graph.dot") && flags==1028); return 0;
}
cudaError_t cudaGraphAddChildGraphNode(cudaGraphNode_t *out, cudaGraph_t g, const cudaGraphNode_t *deps,
                                       size_t n, cudaGraph_t child) {
    assert(g==G && *deps==A && n==W && child==C); *out=B; return 0;
}
cudaError_t cudaGraphChildGraphNodeGetGraph(cudaGraphNode_t node, cudaGraph_t *out) {
    assert(node==B); *out=C; return 0;
}
cudaError_t cudaGraphExecChildGraphNodeSetParams(cudaGraphExec_t e, cudaGraphNode_t node, cudaGraph_t child) {
    assert(e==E && node==B && child==C); return 0;
}
cudaError_t cudaGraphNodeFindInClone(cudaGraphNode_t *out, cudaGraphNode_t node, cudaGraph_t g) {
    assert(node==A && g==C); *out=B; return 0;
}
cudaError_t cudaGraphDestroyNode(cudaGraphNode_t node) { assert(node==B); return 773; }
cudaError_t cudaGraphNodeGetType(cudaGraphNode_t node, enum cudaGraphNodeType *kind) {
    assert(node==A); *kind=cudaGraphNodeTypeMemcpy; return 0;
}
cudaError_t cudaGraphNodeSetEnabled(cudaGraphExec_t e, cudaGraphNode_t node, unsigned value) {
    assert(e==E && node==B && value==0); return 0;
}
cudaError_t cudaGraphNodeGetEnabled(cudaGraphExec_t e, cudaGraphNode_t node, unsigned *value) {
    assert(e==E && node==B); *value=1; return 0;
}
cudaError_t cudaGraphGetNodes(cudaGraph_t g, cudaGraphNode_t *out, size_t *n) {
    assert(g==G && !out); *n=W; return 0;
}
cudaError_t cudaGraphGetRootNodes(cudaGraph_t g, cudaGraphNode_t *out, size_t *n) {
    assert(g==G && *n==1); out[0]=A; return 0;
}
cudaError_t cudaGraphAddEmptyNode(cudaGraphNode_t *out, cudaGraph_t g, const cudaGraphNode_t *inputs, size_t n) {
    assert(g==G && !inputs && !n); *out=A; return 0;
}
#define EDGES(OP) \
cudaError_t cudaGraph##OP##Dependencies(cudaGraph_t g,const cudaGraphNode_t *a,const cudaGraphNode_t *b,size_t n) { \
    assert(g==G && *a==A && *b==B && n==W); return 0; \
} \
cudaError_t cudaGraph##OP##Dependencies_v2(cudaGraph_t g,const cudaGraphNode_t *a,const cudaGraphNode_t *b,const cudaGraphEdgeData *data,size_t n) { \
    assert(data->from_port==2 && data->type==1); return cudaGraph##OP##Dependencies(g,a,b,n); \
}
EDGES(Add)
EDGES(Remove)
cudaError_t cudaGraphGetEdges(cudaGraph_t g, cudaGraphNode_t *a, cudaGraphNode_t *b, size_t *n) {
    assert(g==G && *n==1); *a=A; *b=B; return 0;
}
cudaError_t cudaGraphGetEdges_v2(cudaGraph_t g, cudaGraphNode_t *a, cudaGraphNode_t *b, cudaGraphEdgeData *data, size_t *n) {
    data->from_port=2; data->type=1; return cudaGraphGetEdges(g,a,b,n);
}
#define NEIGHBORS(OP) \
cudaError_t cudaGraphNodeGet##OP(cudaGraphNode_t node, cudaGraphNode_t *list, size_t *n) { \
    assert(node==A && *n==1); *list=B; return 0; \
} \
cudaError_t cudaGraphNodeGet##OP##_v2(cudaGraphNode_t node, cudaGraphNode_t *list, cudaGraphEdgeData *data, size_t *n) { \
    data->from_port=2; data->type=1; return cudaGraphNodeGet##OP(node,list,n); \
}
NEIGHBORS(Dependencies)
NEIGHBORS(DependentNodes)
#define PARAMS(NAME,TY) \
static struct TY stored_##NAME; \
cudaError_t cudaGraphAdd##NAME##Node(cudaGraphNode_t *out,cudaGraph_t g,const cudaGraphNode_t *dep,size_t n,const struct TY *p) { \
    assert(g==G && *dep==A && n==1); *out=B; stored_##NAME=*p; return 0; \
} \
cudaError_t cudaGraph##NAME##NodeGetParams(cudaGraphNode_t node, struct TY *p) { \
    assert(node==B); *p=stored_##NAME; return 0; \
} \
cudaError_t cudaGraph##NAME##NodeSetParams(cudaGraphNode_t node,const struct TY *p) { \
    assert(node==B); stored_##NAME=*p; return 0; \
} \
cudaError_t cudaGraphExec##NAME##NodeSetParams(cudaGraphExec_t e,cudaGraphNode_t node,const struct TY *p) { \
    assert(e==E); return cudaGraph##NAME##NodeSetParams(node,p); \
}
PARAMS(Kernel,cudaKernelNodeParams)
PARAMS(Memcpy,cudaMemcpy3DParms)
PARAMS(Memset,cudaMemsetParams)
PARAMS(Host,cudaHostNodeParams)
#define EVENT(NAME) \
cudaError_t cudaGraphAddEvent##NAME##Node(cudaGraphNode_t *out,cudaGraph_t g,const cudaGraphNode_t *dep,size_t n,cudaEvent_t evt) { \
    assert(g==G && *dep==A && n==1 && evt==EVT); *out=B; return 0; \
} \
cudaError_t cudaGraphEvent##NAME##NodeGetEvent(cudaGraphNode_t node, cudaEvent_t *evt) { \
    assert(node==B); *evt=EVT; return 0; \
} \
cudaError_t cudaGraphEvent##NAME##NodeSetEvent(cudaGraphNode_t node, cudaEvent_t evt) { \
    assert(node==B && evt==EVT); return 0; \
} \
cudaError_t cudaGraphExecEvent##NAME##NodeSetEvent(cudaGraphExec_t e,cudaGraphNode_t node,cudaEvent_t evt) { \
    assert(e==E); return cudaGraphEvent##NAME##NodeSetEvent(node,evt); \
}
EVENT(Wait)
EVENT(Record)
cudaError_t cudaGraphMemcpyNodeSetParams1D(cudaGraphNode_t node, void *dst, const void *src, size_t bytes, enum cudaMemcpyKind kind) {
    assert(node==B && dst==DST && src==SRC && bytes==W && kind==cudaMemcpyDeviceToHost); return 0;
}
cudaError_t cudaGraphExecMemcpyNodeSetParams1D(cudaGraphExec_t e,cudaGraphNode_t node,void *dst,const void *src,size_t bytes,enum cudaMemcpyKind kind) {
    assert(e==E); return cudaGraphMemcpyNodeSetParams1D(node,dst,src,bytes,kind);
}
cudaError_t cudaGraphAddMemcpyNode1D(cudaGraphNode_t *out,cudaGraph_t g,const cudaGraphNode_t *dep,size_t n,
                                     void *dst,const void *src,size_t bytes,enum cudaMemcpyKind kind) {
    assert(g==G && *dep==A && n==1); *out=B; return cudaGraphMemcpyNodeSetParams1D(*out,dst,src,bytes,kind);
}
