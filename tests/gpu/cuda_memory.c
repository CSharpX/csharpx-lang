// Exercise the runtime ABI with distinct >4GiB host, alias and managed addresses.
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
struct cudaPointerAttributes { int type, device; void *devicePointer, *hostPointer; };
#endif
#define HOST ((void *)(uintptr_t)0x200000123ull)
#define DEVICE ((void *)(uintptr_t)0x400000123ull)
#define MANAGED ((void *)(uintptr_t)0x800000123ull)
#define LEN (0x10000001full)
static unsigned registered;
cudaError_t cudaHostRegister(void *p, size_t n, unsigned flags) {
    assert(p == HOST && n == LEN && flags == 10 && !registered);
    registered = flags;
    return 0;
}
cudaError_t cudaHostUnregister(void *p) {
    assert(p == HOST && registered);
    registered = 0;
    return 0;
}
cudaError_t cudaHostGetDevicePointer(void **out, void *in, unsigned flag) {
    assert(in == HOST && !flag && registered);
    *out = DEVICE;
    return 0;
}
cudaError_t cudaHostGetFlags(unsigned *out, void *in) {
    assert(in == HOST && !registered);
    *out = 5;
    return 0;
}
cudaError_t cudaPointerGetAttributes(struct cudaPointerAttributes *a, const void *ptr) {
    assert((ptr == DEVICE && registered) || (ptr == MANAGED && !registered));
    a->type = ptr == DEVICE ? 1 : 3;
    a->device = 2;
    a->devicePointer = (void *)ptr;
    a->hostPointer = ptr == DEVICE ? HOST : MANAGED;
    return 0;
}
cudaError_t cudaMallocManaged(void **p, size_t n, unsigned flags) {
    assert(n == LEN && flags == 1 && !registered);
    *p = MANAGED;
    return 0;
}
