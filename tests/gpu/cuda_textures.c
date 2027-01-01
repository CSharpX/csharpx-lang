// Independent CUDA ABI checks for the anonymous resource union, fixed
// arrays, optional view pointer and 64-bit opaque object handles.
#include <assert.h>
#include <stdint.h>
#include <stddef.h>
#ifdef CSXX_TEST_CUDA_HEADERS
#include <cuda_runtime_api.h>
#else
typedef int cudaError_t;
typedef unsigned long long cudaTextureObject_t;
typedef unsigned long long cudaSurfaceObject_t;
struct cudaChannelFormatDesc { int x,y,z,w,f; };
struct cudaResourceDesc {
    int resType;
    union {
        struct { void *array; } array;
        struct { void *mipmap; } mipmap;
        struct { void *devPtr; struct cudaChannelFormatDesc desc; size_t sizeInBytes; } linear;
        struct { void *devPtr; struct cudaChannelFormatDesc desc; size_t width,height,pitchInBytes; } pitch2D;
    } res;
};
struct cudaTextureDesc {
    int addressMode[3], filterMode, readMode, sRGB;
    float borderColor[4];
    int normalizedCoords;
    unsigned maxAnisotropy;
    int mipmapFilterMode;
    float mipmapLevelBias, minMipmapLevelClamp, maxMipmapLevelClamp;
    int disableTrilinearOptimization, seamlessCubemap;
};
struct cudaResourceViewDesc {
    int format;
    size_t width, height, depth;
    unsigned firstMipmapLevel,lastMipmapLevel,firstLayer,lastLayer;
};
#endif

#define TEX 0xf1234567fedcba09ULL
#define SURF 0x8abcdef132654980ULL
static struct cudaResourceDesc image;
static struct cudaTextureDesc sampler;
static struct cudaResourceViewDesc view;
cudaError_t cudaCreateTextureObject(cudaTextureObject_t *out, const struct cudaResourceDesc *r,
                                    const struct cudaTextureDesc *t, const struct cudaResourceViewDesc *v) {
    assert(t->addressMode[2]==3 && t->borderColor[3]==-.25f && t->seamlessCubemap==1);
    assert(t->mipmapLevelBias==.125f && t->maxAnisotropy==11 && t->normalizedCoords);
    if (v) {
        assert(r->resType==1 && (uintptr_t)r->res.mipmap.mipmap==0x100000025ULL);
        assert(v->format==22 && v->width==0x200000001ULL && v->height==32 && v->depth==5);
        assert(v->lastLayer==4 && v->firstMipmapLevel==2);
        view=*v;
    } else {
        assert(r->resType==3 && (uintptr_t)r->res.pitch2D.devPtr==0x100000041ULL);
        assert(r->res.pitch2D.desc.f==2 && r->res.pitch2D.desc.x==32);
        assert(r->res.pitch2D.width==35 && r->res.pitch2D.height==51);
        assert(r->res.pitch2D.pitchInBytes==0x400000020ULL);
    }
    *out=TEX; image=*r; sampler=*t; return 0;
}
cudaError_t cudaGetTextureObjectResourceDesc(struct cudaResourceDesc *r,cudaTextureObject_t t) {
    assert(t==TEX); *r=image; return 0;
}
cudaError_t cudaGetTextureObjectTextureDesc(struct cudaTextureDesc *s,cudaTextureObject_t t) {
    assert(t==TEX); *s=sampler; return 0;
}
cudaError_t cudaGetTextureObjectResourceViewDesc(struct cudaResourceViewDesc *v,cudaTextureObject_t t) {
    assert(t==TEX); *v=view; return 0;
}
cudaError_t cudaDestroyTextureObject(cudaTextureObject_t t) { assert(t==TEX); return 0; }
cudaError_t cudaCreateSurfaceObject(cudaSurfaceObject_t *out,const struct cudaResourceDesc *r) {
    assert(r->resType==0 && (uintptr_t)r->res.array.array==0x100000043ULL);
    *out=SURF; image=*r; return 0;
}
cudaError_t cudaGetSurfaceObjectResourceDesc(struct cudaResourceDesc *r,cudaSurfaceObject_t t) {
    assert(t==SURF); *r=image; return 0;
}
cudaError_t cudaDestroySurfaceObject(cudaSurfaceObject_t t) { assert(t==SURF); return 0; }
