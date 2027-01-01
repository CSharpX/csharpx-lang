// CUDART device symbol and graph copy ABI. Test wide byte counts and
// offsets without allocating or dereferencing any device memory.
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaGraph_t, *cudaGraphNode_t, *cudaGraphExec_t, *cudaStream_t;
enum cudaMemcpyKind { cudaMemcpyHostToDevice=1, cudaMemcpyDeviceToHost=2 };
#endif

#define PTR(i) ((void *)(uintptr_t)(0x100000000ULL+(i)))
#define LEN 0x100000009ULL
#define OFF 0x200000040ULL

cudaError_t cudaGetSymbolAddress(void **result, const void *symbol) {
    assert(symbol == PTR(1));
    *result = PTR(2);
    return 0;
}

cudaError_t cudaGetSymbolSize(size_t *size, const void *symbol) {
    assert(symbol == PTR(1));
    *size = LEN + OFF;
    return 0;
}

static void verify(const void *a, const void *b, size_t size, size_t offset, enum cudaMemcpyKind kind, int to) {
    assert(a == (to ? PTR(1) : PTR(2)) && b == (to ? PTR(2) : PTR(1)));
    assert(size == LEN && offset == OFF);
    assert(kind == (to ? cudaMemcpyHostToDevice : cudaMemcpyDeviceToHost));
}

cudaError_t cudaMemcpyToSymbol(const void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind) {
    verify(a,b,size,offset,kind,1);
    return 0;
}

cudaError_t cudaMemcpyFromSymbol(void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind) {
    verify(a,b,size,offset,kind,0);
    return 0;
}

cudaError_t cudaMemcpyToSymbolAsync(const void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind, cudaStream_t stream) {
    verify(a,b,size,offset,kind,1);
    assert(stream == PTR(5));
    return 0;
}

cudaError_t cudaMemcpyFromSymbolAsync(void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind, cudaStream_t stream) {
    verify(a,b,size,offset,kind,0);
    assert(stream == NULL);
    return 0;
}

cudaError_t cudaGraphAddMemcpyNodeToSymbol(cudaGraphNode_t *out, cudaGraph_t graph, const cudaGraphNode_t *deps, size_t n, const void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind) {
    verify(a,b,size,offset,kind,1);
    assert(graph == PTR(3) && !deps && n == 0);
    *out = (cudaGraphNode_t)PTR(6);
    return 0;
}

cudaError_t cudaGraphAddMemcpyNodeFromSymbol(cudaGraphNode_t *out, cudaGraph_t graph, const cudaGraphNode_t *deps, size_t n, void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind) {
    verify(a,b,size,offset,kind,0);
    assert(graph == PTR(3) && !deps && n == 0);
    *out = (cudaGraphNode_t)PTR(7);
    return 0;
}

cudaError_t cudaGraphMemcpyNodeSetParamsToSymbol(cudaGraphNode_t node, const void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind) {
    verify(a,b,size,offset,kind,1);
    assert(node == PTR(6));
    return 0;
}

cudaError_t cudaGraphMemcpyNodeSetParamsFromSymbol(cudaGraphNode_t node, void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind) {
    verify(a,b,size,offset,kind,0);
    assert(node == PTR(7));
    return 0;
}

cudaError_t cudaGraphExecMemcpyNodeSetParamsToSymbol(cudaGraphExec_t exec, cudaGraphNode_t node, const void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind) {
    verify(a,b,size,offset,kind,1);
    assert(exec == PTR(4));
    assert(node == PTR(6));
    return 0;
}

cudaError_t cudaGraphExecMemcpyNodeSetParamsFromSymbol(cudaGraphExec_t exec, cudaGraphNode_t node, void *a, const void *b,
    size_t size, size_t offset, enum cudaMemcpyKind kind) {
    verify(a,b,size,offset,kind,0);
    assert(exec == PTR(4));
    assert(node == PTR(7));
    return 533;
}
