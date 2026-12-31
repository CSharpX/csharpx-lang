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
