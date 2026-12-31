// Exercise the runtime ABI with distinct >4GiB host, alias and managed addresses.
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaStream_t;
enum cudaMemoryAdvise { Advise1 = 1, Advise6 = 6 };
enum cudaMemRangeAttribute { Range1 = 1, Range8 = 8 };
struct cudaMemLocation { int type, id; };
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

cudaError_t cudaMemAdvise(const void *ptr, size_t size, enum cudaMemoryAdvise hint, int device) {
    assert(ptr == MANAGED && size == LEN && hint == 5 && device == -1);
    return 0;
}
cudaError_t cudaMemAdvise_v2(const void *ptr, size_t size, enum cudaMemoryAdvise hint,
                             struct cudaMemLocation loc) {
    assert(ptr == MANAGED && size == LEN && hint == 3 && loc.type == 1 && loc.id == 7);
    return 0;
}
cudaError_t cudaMemPrefetchAsync(const void *ptr, size_t size, int device, cudaStream_t stream) {
    assert(ptr == MANAGED && size == LEN && device == -1 && !stream);
    return 0;
}
cudaError_t cudaMemPrefetchAsync_v2(const void *ptr, size_t size, struct cudaMemLocation loc,
                                    unsigned flags, cudaStream_t stream) {
    assert(ptr == MANAGED && size == LEN && !flags && stream == DEVICE);
    assert(loc.type == 1 && loc.id == 7);
    return 0;
}
cudaError_t cudaMemRangeGetAttribute(void *data, size_t bytes, enum cudaMemRangeAttribute attr,
                                      const void *ptr, size_t size) {
    assert(ptr == MANAGED && size == LEN && attr == 4 && bytes == 4);
    *(int *)data = -1;
    return 0;
}
cudaError_t cudaMemRangeGetAttributes(void **data, size_t *sizes, enum cudaMemRangeAttribute *attrs,
                                       size_t n, const void *ptr, size_t size) {
    assert(ptr == MANAGED && size == LEN && n == 2 && sizes[0] == 4 && sizes[1] == 4);
    assert(attrs[0] == 5 && attrs[1] == 6);
    *(int *)data[0] = 1;
    *(int *)data[1] = 7;
    return 0;
}
