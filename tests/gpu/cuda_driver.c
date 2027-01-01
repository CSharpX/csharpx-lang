// Compile both with CUDART headers and without any vendor installation.
#include <assert.h>
#include <stdint.h>
#include <string.h>

#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef struct { unsigned char bytes[16]; } cudaUUID_t;
enum cudaDriverEntryPointQueryResult {
    cudaDriverEntryPointSuccess, cudaDriverEntryPointSymbolNotFound,
    cudaDriverEntryPointVersionNotSufficent
};
typedef void *cudaAsyncCallbackHandle_t;
typedef struct {
    int type;
    union { struct { unsigned long long bytesOverBudget; } overBudget; } info;
} cudaAsyncNotificationInfo_t;
typedef void (*cudaAsyncCallback)(cudaAsyncNotificationInfo_t *, void *, cudaAsyncCallbackHandle_t);
#endif

static int token, seen;

static void notify(cudaAsyncNotificationInfo_t *info, void *data, cudaAsyncCallbackHandle_t callback) {
    assert(info->type == 1 && info->info.overBudget.bytesOverBudget == 8589934599ULL);
    assert(data == (void *)(uintptr_t)0x123456789ULL && (void *)callback == &token);
    seen++;
}

cudaError_t cudaGetDriverEntryPoint(const char *name, void **fn, unsigned long long flags,
                                    enum cudaDriverEntryPointQueryResult *status) {
    assert(name && fn && status && flags == 2);
    *fn = NULL;
    if (!strcmp(name, "cuMissing")) {
        *status = cudaDriverEntryPointSymbolNotFound;
        return 0;
    }
    assert(!strcmp(name, "cuNotify"));
    *fn = (void *)notify;
    *status = cudaDriverEntryPointSuccess;
    return 0;
}

cudaError_t cudaGetDriverEntryPointByVersion(const char *name, void **fn, unsigned int version,
                                             unsigned long long flags,
                                             enum cudaDriverEntryPointQueryResult *status) {
    assert(!strcmp(name, "cuNotify") && fn && status && flags == 0x100000001ULL);
    *fn = NULL;
    *status = cudaDriverEntryPointVersionNotSufficent;
    if (version == 11010) return 0;
    assert(version == 12060);
    *fn = (void *)notify;
    *status = cudaDriverEntryPointSuccess;
    return 37;
}

cudaError_t cudaGetExportTable(const void **table, const cudaUUID_t *id) {
    assert(id->bytes[0] == 11 && (unsigned char)id->bytes[15] == 251);
    *table = &token;
    return 0;
}

cudaError_t cudaDeviceRegisterAsyncNotification(int device, cudaAsyncCallback fn, void *data,
                                               cudaAsyncCallbackHandle_t *callback) {
    assert(device == 3 && fn == notify && !seen);
    *callback = (cudaAsyncCallbackHandle_t)&token;
    cudaAsyncNotificationInfo_t info = {0};
    info.type = 1;
    info.info.overBudget.bytesOverBudget = 8589934599ULL;
    fn(&info, data, *callback);
    return 0;
}

cudaError_t cudaDeviceUnregisterAsyncNotification(int device, cudaAsyncCallbackHandle_t handle) {
    assert(device == 3 && (void *)handle == &token && seen == 1);
    return 928;
}

cudaError_t cudaSetDoubleForDevice(double *d) { assert(*d == 1.25); *d = -2.5; return 0; }
cudaError_t cudaSetDoubleForHost(double *d) { assert(*d == -2.5); *d = 1.25; return 0; }
