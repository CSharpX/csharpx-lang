// Link the same ABI probe with and without a local CUDA toolkit.
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaMemPool_t, *cudaStream_t;
enum cudaMemAllocationHandleType { Posix = 1 };
enum cudaMemAccessFlags { NoAccess = 0, Owner = 3 };
enum cudaMemPoolAttr { Reuse = 2, Limit = 4 };
struct cudaMemLocation { int type, id; };
struct cudaMemAccessDesc { struct cudaMemLocation location; unsigned flags; };
struct cudaMemPoolProps {
    int allocType, handleTypes;
    struct cudaMemLocation location;
    void *win32SecurityAttributes;
    size_t maxSize;
    unsigned short usage;
    unsigned char reserved[54];
};
struct cudaMemPoolPtrExportData { unsigned char reserved[64]; };
#endif
#define BASE ((cudaMemPool_t)(uintptr_t)0x100000017ull)
#define CUSTOM ((cudaMemPool_t)(uintptr_t)0x200000019ull)
#define STREAM ((cudaStream_t)(uintptr_t)0x30000001bull)
#define POINTER ((void *)(uintptr_t)0x40000001dull)
#define LARGE (0x50000001full)
static cudaMemPool_t active = BASE;
static uint64_t limit;
static int reuse;
cudaError_t cudaDeviceGetDefaultMemPool(cudaMemPool_t *p, int device) {
    assert(device == 7);
    *p = BASE;
    return 0;
}
cudaError_t cudaDeviceGetMemPool(cudaMemPool_t *p, int device) {
    assert(device == 7);
    *p = active;
    return 0;
}
cudaError_t cudaDeviceSetMemPool(int device, cudaMemPool_t p) {
    assert(device == 7 && p == CUSTOM);
    active = p;
    return 0;
}
cudaError_t cudaMemPoolCreate(cudaMemPool_t *p, const struct cudaMemPoolProps *props) {
    assert(props->allocType == 1 && props->handleTypes == 1 && !props->win32SecurityAttributes);
    assert(props->location.type == 1 && props->location.id == 7 && props->maxSize == LARGE);
    assert(!props->usage && !props->reserved[53]);
    *p = CUSTOM;
    return 0;
}
cudaError_t cudaMemPoolDestroy(cudaMemPool_t p) {
    assert(p == CUSTOM);
    return (cudaError_t)746;
}
cudaError_t cudaMemPoolTrimTo(cudaMemPool_t p, size_t keep) {
    assert(p == CUSTOM && keep == LARGE);
    return 0;
}
cudaError_t cudaMemPoolSetAttribute(cudaMemPool_t p, enum cudaMemPoolAttr attr, void *data) {
    assert(p == CUSTOM && (attr == 2 || attr == 4));
    if (attr == 2) reuse = *(int *)data;
    else limit = *(uint64_t *)data;
    return 0;
}
cudaError_t cudaMemPoolGetAttribute(cudaMemPool_t p, enum cudaMemPoolAttr attr, void *data) {
    assert(p == CUSTOM && (attr == 2 || attr == 4));
    if (attr == 2) *(int *)data = reuse;
    else *(uint64_t *)data = limit;
    return 0;
}
cudaError_t cudaMemPoolSetAccess(cudaMemPool_t p, const struct cudaMemAccessDesc *d, size_t count) {
    assert(p == CUSTOM && count == 1 && d->location.type == 1 && d->location.id == 7 && d->flags == 3);
    return 0;
}
cudaError_t cudaMemPoolGetAccess(enum cudaMemAccessFlags *flags, cudaMemPool_t p, struct cudaMemLocation *loc) {
    assert(p == CUSTOM && loc->type == 1 && loc->id == 7);
    *flags = (enum cudaMemAccessFlags)3;
    return 0;
}
cudaError_t cudaMallocFromPoolAsync(void **ptr, size_t bytes, cudaMemPool_t p, cudaStream_t s) {
    assert(p == CUSTOM && bytes == LARGE && s == STREAM);
    *ptr = POINTER;
    return 0;
}
cudaError_t cudaMemPoolExportToShareableHandle(void *fd, cudaMemPool_t p,
                                              enum cudaMemAllocationHandleType kind, unsigned flags) {
    assert(p == CUSTOM && kind == 1 && !flags);
    *(int *)fd = 59;
    return 0;
}
cudaError_t cudaMemPoolImportFromShareableHandle(cudaMemPool_t *p, void *fd,
                                                enum cudaMemAllocationHandleType kind, unsigned flags) {
    assert((uintptr_t)fd == 59 && kind == 1 && !flags);
    *p = CUSTOM;
    return 0;
}
cudaError_t cudaMemPoolExportPointer(struct cudaMemPoolPtrExportData *d, void *ptr) {
    assert(ptr == POINTER);
    d->reserved[0] = 17;
    d->reserved[63] = 23;
    return 0;
}
cudaError_t cudaMemPoolImportPointer(void **ptr, cudaMemPool_t p, struct cudaMemPoolPtrExportData *d) {
    assert(p == CUSTOM && d->reserved[0] == 17 && d->reserved[63] == 23);
    *ptr = POINTER;
    return 0;
}
