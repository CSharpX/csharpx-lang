// Compare the host ABI to CUDA's C header, including by-value cudaExtent
// and the last parameters passed on the stack on AArch64.
#include <stddef.h>
#include <stdint.h>
#include <assert.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef struct cudaArray *cudaArray_t;
typedef const struct cudaArray *cudaArray_const_t;
typedef struct cudaMipmappedArray *cudaMipmappedArray_t;
typedef const struct cudaMipmappedArray *cudaMipmappedArray_const_t;
typedef void *cudaStream_t;
enum cudaMemcpyKind { Infer = 4 };
struct cudaChannelFormatDesc { int x,y,z,w,f; };
struct cudaExtent { size_t width,height,depth; };
struct cudaArrayMemoryRequirements { size_t size, alignment; unsigned reserved[4]; };
struct cudaArraySparseProperties {
    struct { unsigned width, height, depth; } tileExtent;
    unsigned miptailFirstLevel;
    unsigned long long miptailSize;
    unsigned flags, reserved[4];
};
#endif

#define IMAGE ((cudaArray_t)(uintptr_t)0x200000041ULL)
#define MIP ((cudaMipmappedArray_t)(uintptr_t)0x300000042ULL)
#define LEVEL ((cudaArray_t)(uintptr_t)0x400000043ULL)
#define STREAM ((cudaStream_t)(uintptr_t)0x500000044ULL)
#define W (0x100000007ULL)

_Static_assert(sizeof(struct cudaChannelFormatDesc) == 20, "format layout");
_Static_assert(offsetof(struct cudaArraySparseProperties, miptailSize) == 16, "tail offset");

cudaError_t cudaMallocArray(cudaArray_t *a, const struct cudaChannelFormatDesc *desc,
                            size_t width, size_t height, unsigned flags) {
    assert(desc->x == 16 && desc->y == 16 && !desc->z && !desc->w && desc->f == 0);
    assert(width == W && height == 17 && flags == 2);
    *a = IMAGE;
    return 0;
}
cudaError_t cudaMallocMipmappedArray(cudaMipmappedArray_t *a, const struct cudaChannelFormatDesc *desc,
                                    struct cudaExtent e, unsigned levels, unsigned flags) {
    assert(desc->f == 0 && e.width == W && e.height == 23 && e.depth == 6);
    assert(levels == 12 && flags == 5);
    *a = MIP;
    return 0;
}
cudaError_t cudaGetMipmappedArrayLevel(cudaArray_t *out, cudaMipmappedArray_const_t m, unsigned level) {
    assert(m == MIP && level == 3);
    *out = LEVEL;
    return 0;
}
cudaError_t cudaArrayGetInfo(struct cudaChannelFormatDesc *desc, struct cudaExtent *extent,
                             unsigned *flags, cudaArray_t array) {
    assert(array == IMAGE);
    *desc = (struct cudaChannelFormatDesc){16,16,0,0,0};
    *extent = (struct cudaExtent){W,17,0};
    *flags = 2;
    return 0;
}
cudaError_t cudaMemcpy2DArrayToArray(cudaArray_t dst, size_t dx, size_t dy, cudaArray_const_t src,
                                     size_t sx, size_t sy, size_t width, size_t height,
                                     enum cudaMemcpyKind kind) {
    assert(dst == LEVEL && dx == W && dy == 3 && src == IMAGE && sx == 4 && sy == 5);
    assert(width == W+4 && height == 7 && (int)kind == 3);
    return 0;
}
cudaError_t cudaMemcpy2DFromArrayAsync(void *dst, size_t pitch, cudaArray_const_t src,
                                      size_t x, size_t y, size_t width, size_t height,
                                      enum cudaMemcpyKind kind, cudaStream_t stream) {
    assert(dst == (void *)(uintptr_t)23 && pitch == W+8 && src == LEVEL && x == W && y == 6);
    assert(width == W && height == 3 && (int)kind == 2 && stream == STREAM);
    return (cudaError_t)923;
}
cudaError_t cudaArrayGetMemoryRequirements(struct cudaArrayMemoryRequirements *p, cudaArray_t array, int device) {
    assert(array == IMAGE && device == 7);
    p->size = W;
    p->alignment = 128;
    return 0;
}
cudaError_t cudaMipmappedArrayGetSparseProperties(struct cudaArraySparseProperties *p, cudaMipmappedArray_t array) {
    assert(array == MIP);
    p->tileExtent.width = 32;
    p->tileExtent.height = 16;
    p->miptailSize = W;
    p->miptailFirstLevel = 5;
    p->flags = 1;
    return 0;
}
cudaError_t cudaFreeArray(cudaArray_t array) { assert(array == IMAGE); return 0; }
cudaError_t cudaFreeMipmappedArray(cudaMipmappedArray_t array) { assert(array == MIP); return 0; }
