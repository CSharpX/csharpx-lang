// Compile the by-value aggregate calls against CUDA 12.6 when available.
#include <assert.h>
#include <stdint.h>
#include <string.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaEvent_t;
typedef struct { char reserved[64]; } cudaIpcEventHandle_t;
typedef struct { char reserved[64]; } cudaIpcMemHandle_t;
#endif

_Static_assert(sizeof(cudaIpcMemHandle_t) == 64, "memory handle");
_Static_assert(sizeof(cudaIpcEventHandle_t) == 64, "event handle");

cudaError_t cudaIpcGetMemHandle(cudaIpcMemHandle_t *out, void *addr) {
    assert((uintptr_t)addr == 0x100000001ULL);
    for (int i=0; i<64; i++) out->reserved[i] = (char)(255-i);
    return 0;
}

cudaError_t cudaIpcOpenMemHandle(void **addr, cudaIpcMemHandle_t h, unsigned flags) {
    assert(flags == 1);
    for (int i=0; i<64; i++) assert((unsigned char)h.reserved[i] == 255-i);
    h.reserved[0] = 0;
    *addr = (void *)(uintptr_t)0x200000002ULL;
    return 0;
}

cudaError_t cudaIpcCloseMemHandle(void *addr) {
    assert((uintptr_t)addr == 0x200000002ULL);
    return 987;
}

cudaError_t cudaIpcGetEventHandle(cudaIpcEventHandle_t *out, cudaEvent_t e) {
    assert((uintptr_t)e == 0x200000002ULL);
    for (int i=0; i<64; i++) out->reserved[i] = (char)(i*3+1);
    return 0;
}

cudaError_t cudaIpcOpenEventHandle(cudaEvent_t *e, cudaIpcEventHandle_t h) {
    for (int i=0; i<64; i++) assert((unsigned char)h.reserved[i] == i*3+1);
    h.reserved[63] = 0;
    *e = (cudaEvent_t)(uintptr_t)0x300000003ULL;
    return 0;
}
