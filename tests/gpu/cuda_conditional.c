#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaGraphNode_t, *cudaGraph_t;
typedef unsigned long long cudaGraphConditionalHandle;
struct cudaConditionalNodeParams {
    cudaGraphConditionalHandle handle;
    int type;
    unsigned size;
    cudaGraph_t *phGraph_out;
};
struct cudaGraphNodeParams {
    int type, reserved0[3];
    union { int64_t reserved1[29]; struct cudaConditionalNodeParams conditional; };
    int64_t reserved2;
};
#endif

#define P(i) ((void *)(uintptr_t)(0x100000000ULL+(i)))
#define H 0xf0000000abcdef12ULL
static cudaGraph_t bodies[1];
cudaError_t cudaGraphConditionalHandleCreate(cudaGraphConditionalHandle *out,cudaGraph_t graph,
        unsigned initial,unsigned flags) {
    assert(graph==P(1));
    if (flags==0) {
        assert(!initial);
        *out=H-1;
    } else {
        if (flags==2) return (cudaError_t)534;
        assert(flags==1 && initial==0xf0010123U);
        *out=H;
    }
    return 0;
}
static cudaError_t add(cudaGraphNode_t *out,cudaGraph_t graph,const cudaGraphNode_t *deps,size_t count,
        struct cudaGraphNodeParams *p) {
    assert(graph==P(1) && count==1 && deps[0]==P(2) && p->type==13 && !p->reserved2);
    assert(!p->reserved0[0] && !p->reserved0[1] && !p->reserved0[2]);
    assert(p->conditional.handle==H && p->conditional.type==1 && p->conditional.size==1);
    assert(!p->conditional.phGraph_out);
    bodies[0]=P(3);
    p->conditional.phGraph_out=bodies;
    *out=P(4);
    return 0;
}
cudaError_t cudaGraphAddNode(cudaGraphNode_t *out,cudaGraph_t graph,const cudaGraphNode_t *deps,size_t count,
        struct cudaGraphNodeParams *p) { return add(out,graph,deps,count,p); }
