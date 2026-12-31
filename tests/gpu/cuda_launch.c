// CUDART 12.6 raw launch headers when available, portable ABI witness otherwise.
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef void *cudaStream_t;
typedef void *cudaFunction_t;
typedef void *cudaKernel_t;
typedef struct dim3 { unsigned x, y, z; } dim3;
typedef struct {
    dim3 gridDim, blockDim;
    size_t dynamicSmemBytes;
    cudaStream_t stream;
    void *attrs;
    unsigned numAttrs;
} cudaLaunchConfig_t;
struct cudaLaunchParams {
    void *func;
    dim3 gridDim, blockDim;
    void **args;
    size_t sharedMem;
    cudaStream_t stream;
};
struct cudaFuncAttributes {
    size_t sharedSizeBytes, constSizeBytes, localSizeBytes;
    int maxThreadsPerBlock, numRegs, ptxVersion, binaryVersion, cacheModeCA;
    int maxDynamicSharedSizeBytes, preferredShmemCarveout, clusterDimMustBeSet;
    int requiredClusterWidth, requiredClusterHeight, requiredClusterDepth;
    int clusterSchedulingPolicyPreference, nonPortableClusterSizeAllowed, reserved[16];
};
enum cudaFuncAttribute { cudaFuncAttributePreferredSharedMemoryCarveout = 9 };
enum cudaFuncCache { cudaFuncCachePreferL1 = 2 };
enum cudaSharedMemConfig { cudaSharedMemBankSizeFourByte = 1 };
#endif

#define FUNC ((void *)(uintptr_t)0x100000007ULL)
#define STREAM ((cudaStream_t)(uintptr_t)0x200000019ULL)
#define BYTES ((size_t)0x300000005ULL)
static void check(const void *f, dim3 grid, dim3 block, void **args, size_t bytes, cudaStream_t stream) {
    assert(f == FUNC && bytes == BYTES && stream == STREAM);
    assert(grid.x == 33 && grid.y == 5 && grid.z == 7);
    assert(block.x == 32 && block.y == 3 && block.z == 2);
    if (args) {
        assert(*(uint8_t *)args[0] == 211);
        assert(*(int64_t *)args[1] == -INT64_C(0x100000004));
    }
}
cudaError_t cudaLaunchKernel(const void *f, dim3 g, dim3 b, void **args, size_t bytes, cudaStream_t stream) {
    assert(args);
    check(f,g,b,args,bytes,stream);
    return 0;
}
cudaError_t cudaLaunchCooperativeKernel(const void *f, dim3 g, dim3 b, void **args, size_t bytes, cudaStream_t stream) {
    assert(args);
    check(f,g,b,args,bytes,stream);
    return 497;
}
cudaError_t cudaLaunchCooperativeKernelMultiDevice(struct cudaLaunchParams *list, unsigned n, unsigned flags) {
    assert(list && n == 1 && flags == 3);
    check(list->func,list->gridDim,list->blockDim,list->args,list->sharedMem,list->stream);
    return 0;
}
cudaError_t cudaLaunchKernelExC(const cudaLaunchConfig_t *config, const void *f, void **args) {
    assert(config->numAttrs == 0 && !config->attrs && args);
    check(f,config->gridDim,config->blockDim,args,config->dynamicSmemBytes,config->stream);
    return 0;
}
cudaError_t cudaGetFuncBySymbol(cudaFunction_t *out, const void *symbol) {
    assert(symbol == FUNC); *out = (cudaFunction_t)FUNC; return 0;
}
cudaError_t cudaGetKernel(cudaKernel_t *out, const void *f) {
    assert(f == FUNC); *out = (cudaKernel_t)FUNC; return 0;
}
cudaError_t cudaFuncGetName(const char **out, const void *f) {
    assert(f == FUNC); *out = "demo_kernel"; return 0;
}
cudaError_t cudaFuncGetAttributes(struct cudaFuncAttributes *attr, const void *f) {
    assert(f == FUNC);
    memset(attr,0,sizeof(*attr));
    attr->sharedSizeBytes = BYTES;
    attr->numRegs = 37;
    attr->requiredClusterDepth = 41;
    attr->reserved[15] = 12345;
    return 0;
}
cudaError_t cudaFuncGetParamInfo(const void *f, size_t i, size_t *offset, size_t *size) {
    assert(f == FUNC && i == 1); *offset = BYTES; *size = 8; return 0;
}
cudaError_t cudaFuncSetAttribute(const void *f, enum cudaFuncAttribute key, int value) {
    assert(f == FUNC && key == cudaFuncAttributePreferredSharedMemoryCarveout && value == -1); return 0;
}
cudaError_t cudaFuncSetCacheConfig(const void *f, enum cudaFuncCache key) {
    assert(f == FUNC && key == cudaFuncCachePreferL1); return 0;
}
cudaError_t cudaFuncSetSharedMemConfig(const void *f, enum cudaSharedMemConfig key) {
    assert(f == FUNC && key == cudaSharedMemBankSizeFourByte); return 0;
}
cudaError_t cudaOccupancyMaxActiveBlocksPerMultiprocessor(int *count, const void *f, int block, size_t bytes) {
    assert(f == FUNC && block == 192 && bytes == BYTES); *count = 7; return 0;
}
cudaError_t cudaOccupancyMaxActiveBlocksPerMultiprocessorWithFlags(int *count, const void *f, int block, size_t bytes, unsigned flags) {
    assert(f == FUNC && block == 192 && bytes == BYTES && flags == 1); *count = 5; return 0;
}
cudaError_t cudaOccupancyAvailableDynamicSMemPerBlock(size_t *bytes, const void *f, int count, int block) {
    assert(f == FUNC && count == 7 && block == 192); *bytes = BYTES; return 0;
}
cudaError_t cudaOccupancyMaxPotentialClusterSize(int *out, const void *f, const cudaLaunchConfig_t *config) {
    check(f,config->gridDim,config->blockDim,NULL,config->dynamicSmemBytes,config->stream);
    *out = 4; return 0;
}
cudaError_t cudaOccupancyMaxActiveClusters(int *out, const void *f, const cudaLaunchConfig_t *config) {
    check(f,config->gridDim,config->blockDim,NULL,config->dynamicSmemBytes,config->stream);
    *out = 11; return 0;
}
