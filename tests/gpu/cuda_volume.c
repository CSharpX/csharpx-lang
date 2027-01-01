// Compile with CSXX_TEST_CUDA_HEADERS against the actual toolkit or use
// independent 64-bit layout declarations in offline compiler tests.
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaStream_t;
struct cudaExtent { size_t width, height, depth; };
struct cudaPitchedPtr { void *ptr; size_t pitch, xsize, ysize; };
struct cudaPos { size_t x, y, z; };
struct cudaMemcpy3DParms {
    void *srcArray;
    struct cudaPos srcPos;
    struct cudaPitchedPtr srcPtr;
    void *dstArray;
    struct cudaPos dstPos;
    struct cudaPitchedPtr dstPtr;
    struct cudaExtent extent;
    int kind;
};
#endif

_Static_assert(sizeof(struct cudaMemcpy3DParms) == 160, "wrong memcpy layout");
_Static_assert(offsetof(struct cudaMemcpy3DParms, kind) == 152, "wrong kind offset");
static const uint64_t width = 0x100000003ULL;
static int calls;
static char handle;

static void check_extent(struct cudaExtent e) {
    assert(e.width == width && e.height == 7 && e.depth == 9);
}

cudaError_t cudaMalloc3D(struct cudaPitchedPtr *p, struct cudaExtent e) {
    check_extent(e);
    *p = (struct cudaPitchedPtr){ &handle, width + 125, width, 7 };
    ++calls;
    return 0;
}

static void check_ptr(struct cudaPitchedPtr p) {
    assert(p.ptr == &handle && p.pitch == width + 125 && p.xsize == width && p.ysize == 7);
}

cudaError_t cudaMemcpy3D(const struct cudaMemcpy3DParms *p) {
    assert(!p->srcArray && p->srcPos.x == width - 1 && p->srcPos.y == 3 && p->srcPos.z == 4);
    check_ptr(p->srcPtr);
    assert(!p->dstArray && p->dstPos.x == 18 && p->dstPos.y == 2 && p->dstPos.z == 0);
    assert((uintptr_t)p->dstPtr.ptr == 19 && p->dstPtr.pitch == 21);
    assert(p->dstPtr.xsize == 20 && p->dstPtr.ysize == 10);
    assert(p->extent.width == 1 && p->extent.height == 3 && p->extent.depth == 4 && p->kind == 2);
    ++calls;
    return 0;
}

cudaError_t cudaMemcpy3DAsync(const struct cudaMemcpy3DParms *p, cudaStream_t stream) {
    assert((uintptr_t)stream == 77);
    return cudaMemcpy3D(p);
}

cudaError_t cudaMemset3D(struct cudaPitchedPtr p, int value, struct cudaExtent e) {
    check_ptr(p);
    assert(value == 0x4567);
    check_extent(e);
    ++calls;
    return 0;
}

cudaError_t cudaMemset3DAsync(struct cudaPitchedPtr p, int value, struct cudaExtent e, cudaStream_t stream) {
    assert((uintptr_t)stream == 77);
    cudaMemset3D(p, value, e);
    return (cudaError_t)17;
}
__attribute__((destructor)) static void finished(void) { assert(calls == 5); }
