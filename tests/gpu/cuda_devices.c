// CUDART 12.6 device/peer boundary. The optional header checks the actual
// function prototypes, including the versioned property symbol.
#include <assert.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
_Static_assert(sizeof(struct cudaDeviceProp) == 1032, "CUDA device property size");
_Static_assert(offsetof(struct cudaDeviceProp, totalGlobalMem) == 288, "global memory");
_Static_assert(offsetof(struct cudaDeviceProp, maxGridSize) == 336, "grid dimensions");
_Static_assert(sizeof(struct cudaMemcpy3DPeerParms) == 168, "peer layout");
#else
typedef int cudaError_t;
enum cudaLimit { cudaLimitStackSize, cudaLimitPrintfFifoSize, cudaLimitMallocHeapSize };
enum cudaFuncCache { cudaFuncCachePreferL1 = 2 };
enum cudaSharedMemConfig { cudaSharedMemBankSizeEightByte = 2 };
enum cudaFlushGPUDirectRDMAWritesTarget { cudaFlushGPUDirectRDMAWritesTargetCurrentDevice };
enum cudaFlushGPUDirectRDMAWritesScope { cudaFlushGPUDirectRDMAWritesToOwner = 100 };
enum cudaGraphMemAttributeType { cudaGraphMemAttrReservedMemHigh = 3 };
struct cudaChannelFormatDesc { int x,y,z,w,f; };
typedef void *cudaStream_t;
enum cudaDeviceAttr { cudaDevAttrHostNumaId = 134 };
enum cudaDeviceP2PAttr { cudaDevP2PAttrAccessSupported = 2 };
struct cudaDeviceProp { unsigned char bytes[1032]; };
struct pos { size_t x,y,z; };
struct pitched { void *ptr; size_t pitch, xsize, ysize; };
struct cudaMemcpy3DPeerParms {
    void *srcArray; struct pos srcPos; struct pitched srcPtr; int srcDevice;
    void *dstArray; struct pos dstPos; struct pitched dstPtr; int dstDevice;
    struct { size_t width, height, depth; } extent;
};
#endif

#define BYTES ((size_t)0x200000003ull)
#define DST ((void *)(uintptr_t)0x100000005ull)
#define SRC ((void *)(uintptr_t)0x100000007ull)
#define STREAM ((cudaStream_t)(uintptr_t)0x100000009ull)
static size_t configured[3];
cudaError_t cudaDeviceSetLimit(enum cudaLimit key, size_t v) {
    assert(key >= 0 && key <= cudaLimitMallocHeapSize);
    configured[key] = v;
    return 0;
}
cudaError_t cudaDeviceGetLimit(size_t *v, enum cudaLimit key) {
    assert(key >= 0 && key <= cudaLimitMallocHeapSize);
    *v = configured[key];
    return 0;
}
cudaError_t cudaSetDevice(int d) { assert(d == 3); return 0; }
cudaError_t cudaDeviceReset(void) { return 619; }
cudaError_t cudaDeviceSynchronize(void) { return 617; }
cudaError_t cudaDeviceSetCacheConfig(enum cudaFuncCache c) { assert(c == cudaFuncCachePreferL1); return 0; }
cudaError_t cudaDeviceGetCacheConfig(enum cudaFuncCache *c) { *c = cudaFuncCachePreferL1; return 0; }
cudaError_t cudaDeviceSetSharedMemConfig(enum cudaSharedMemConfig c) { assert(c == cudaSharedMemBankSizeEightByte); return 0; }
cudaError_t cudaDeviceGetSharedMemConfig(enum cudaSharedMemConfig *c) { *c = cudaSharedMemBankSizeEightByte; return 0; }
cudaError_t cudaDeviceGetPCIBusId(char *buf, int len, int d) {
    assert(d == 3 && len >= 13);
    memcpy(buf, "0000:bd:0a.4", 13);
    return 0;
}
cudaError_t cudaDeviceGetByPCIBusId(int *d, const char *id) {
    assert(!strcmp(id, "0000:bd:0a.4"));
    *d = 3;
    return 0;
}
cudaError_t cudaDeviceGetTexture1DLinearMaxWidth(size_t *w, const struct cudaChannelFormatDesc *f, int d) {
    assert(d == 3 && f->x == 16 && f->y == 16 && !f->z && !f->w && f->f == 2);
    *w = BYTES;
    return 0;
}
cudaError_t cudaDeviceFlushGPUDirectRDMAWrites(enum cudaFlushGPUDirectRDMAWritesTarget target,
                                              enum cudaFlushGPUDirectRDMAWritesScope scope) {
    assert(target == cudaFlushGPUDirectRDMAWritesTargetCurrentDevice && scope == cudaFlushGPUDirectRDMAWritesToOwner);
    return 0;
}
cudaError_t cudaDeviceGraphMemTrim(int d) { assert(d == 3); return 0; }
cudaError_t cudaDeviceGetGraphMemAttribute(int d, enum cudaGraphMemAttributeType key, void *v) {
    assert(d == 3 && key == cudaGraphMemAttrReservedMemHigh);
    *(uint64_t *)v = BYTES;
    return 0;
}
cudaError_t cudaDeviceSetGraphMemAttribute(int d, enum cudaGraphMemAttributeType key, void *v) {
    assert(d == 3 && key == cudaGraphMemAttrReservedMemHigh && !*(uint64_t *)v);
    return 0;
}
cudaError_t cudaSetValidDevices(int *ids, int n) { assert(n == 2 && ids[0] == 3 && ids[1] == 2); return 0; }
cudaError_t cudaDeviceGetNvSciSyncAttributes(void *p, int d, int flags) {
    assert(p == DST && d == 3 && flags == 3);
    return 0;
}
cudaError_t cudaCtxResetPersistingL2Cache(void) { return 613; }
cudaError_t cudaGetDeviceProperties_v2(struct cudaDeviceProp *p, int d) {
    assert(d == 3);
    unsigned char *bytes = (unsigned char *)p;
    memset(bytes, 0, sizeof(*p));
    memcpy(bytes, "Test 12.6", 10);
    bytes[271] = 255;
    bytes[279] = 99;
    size_t size = BYTES;
    int grid = 12345, cores = 128, tail = -19;
    memcpy(bytes + 288, &size, sizeof(size));
    memcpy(bytes + 344, &grid, sizeof(grid));
    memcpy(bytes + 388, &cores, sizeof(cores));
    memcpy(bytes + 792 + 59 * 4, &tail, sizeof(tail));
    return 0;
}
cudaError_t cudaChooseDevice(int *d, const struct cudaDeviceProp *p) {
    size_t bytes;
    memcpy(&bytes, (const unsigned char *)p + 288, sizeof(bytes));
    assert(bytes == BYTES);
    *d = 3;
    return 0;
}
cudaError_t cudaDeviceGetAttribute(int *value, enum cudaDeviceAttr key, int d) {
    assert(key == cudaDevAttrHostNumaId && d == 3); *value = -1; return 0;
}
cudaError_t cudaGetDeviceFlags(unsigned *flags) { *flags = 0x82u; return 0; }
cudaError_t cudaSetDeviceFlags(unsigned flags) { assert(flags == 0x82u); return 0; }
cudaError_t cudaInitDevice(int d, unsigned flags, unsigned mode) {
    assert(d == 3 && flags == 0x82 && mode == 1); return 0;
}
cudaError_t cudaDriverGetVersion(int *v) { *v = 12070; return 0; }
cudaError_t cudaRuntimeGetVersion(int *v) { *v = 12060; return 0; }
const char *cudaGetErrorName(cudaError_t e) { assert(e == 101); return "cudaErrorInvalidDevice"; }
const char *cudaGetErrorString(cudaError_t e) { assert(e == 101); return "invalid device ordinal"; }
cudaError_t cudaDeviceGetP2PAttribute(int *value, enum cudaDeviceP2PAttr key, int src, int dst) {
    assert(key == cudaDevP2PAttrAccessSupported && src == 3 && dst == 2); *value = 1; return 0;
}
cudaError_t cudaDeviceCanAccessPeer(int *can, int src, int dst) {
    assert(src == 3 && dst == 2); *can = 1; return 0;
}
cudaError_t cudaDeviceEnablePeerAccess(int dst, unsigned flags) { assert(dst == 2 && !flags); return 0; }
cudaError_t cudaDeviceDisablePeerAccess(int dst) { assert(dst == 2); return 0; }
cudaError_t cudaMemcpyPeer(void *dst, int d, const void *src, int s, size_t n) {
    assert(dst == DST && d == 2 && src == SRC && s == 3 && n == BYTES); return 0;
}
cudaError_t cudaMemcpyPeerAsync(void *dst, int d, const void *src, int s, size_t n, cudaStream_t stream) {
    assert(stream == STREAM); return cudaMemcpyPeer(dst, d, src, s, n);
}
cudaError_t cudaMemcpy3DPeer(const struct cudaMemcpy3DPeerParms *p) {
    assert(!p->srcArray && !p->dstArray);
    assert(p->srcPos.y == 5 && p->dstPos.z == 9);
    assert(p->srcPtr.ptr == SRC && p->dstPtr.ptr == DST && p->dstPtr.pitch == BYTES);
    assert(p->srcDevice == 3 && p->dstDevice == 2 && p->extent.depth == BYTES);
    return 0;
}
cudaError_t cudaMemcpy3DPeerAsync(const struct cudaMemcpy3DPeerParms *p, cudaStream_t stream) {
    assert(stream == STREAM); return cudaMemcpy3DPeer(p);
}
