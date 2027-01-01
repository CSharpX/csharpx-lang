// The corresponding ImageLayout lives in PortableTextures.csxx.
// Host IDs are checked and translated by the generated launch wrapper.
struct CsxxImage {
    uint64_t address, pitch;
    int32_t width, height, depth, element, kind, bits;
    int32_t xMode, yMode, zMode, normalized, filter;
    int32_t firstLevel, lastLevel, minLayer, layers, layered, mipFilter;
    float bias, minClamp, maxClamp, border;
    int32_t readMode;
};
static_assert(sizeof(CsxxImage) == 104, "image launch layout");
static_assert(__builtin_offsetof(CsxxImage,xMode) == 40 &&
              __builtin_offsetof(CsxxImage,firstLevel) == 60 &&
              __builtin_offsetof(CsxxImage,bias) == 84 &&
              __builtin_offsetof(CsxxImage,readMode) == 100, "image field offsets");
using CsxxImageRef = const CSXX_IMAGE_GM CsxxImage*;

struct CsxxImageLevel {
    uint64_t base, pitch;
    int width, height, depth;
};
CSXX_IMAGE_INLINE CsxxImageLevel csxx_image_level(CsxxImageRef p, int level) {
    CsxxImageLevel s{p->address, p->pitch, p->width, p->height, p->depth};
    for (int i=0; i<level; ++i) {
        // Each mip starts on a 128-byte boundary. Array layers never shrink.
        const uint64_t bytes = s.pitch*s.height*s.depth;
        s.base += (bytes + 127) & ~uint64_t(127);
        if (s.width>1) s.width >>= 1;
        if (s.height>1) s.height >>= 1;
        if (s.depth>1 && !p->layered) s.depth >>= 1;
        s.pitch = uint64_t(s.width)*p->element;
    }
    return s;
}

CSXX_IMAGE_INLINE int csxx_image_limit(int i, int n) {
    return i<0 ? 0 : i>=n ? n-1 : i;
}

CSXX_IMAGE_INLINE int csxx_image_axis(int i, int n, int mode) {
    if (i>=0 && i<n) return i;
    if (mode==3) return -1;
    if (mode==1) return csxx_image_limit(i,n);
    const int64_t period=mode==0 ? n : int64_t(n)*2;
    int64_t x=int64_t(i)%period;
    if (x<0) x+=period;
    return int(x<n ? x : period-1-x);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_image_load(CsxxImageRef p, uint64_t addr) {
    if (p->kind==2) {
        if (p->bits==16) return T(csxx_f16_f32(*reinterpret_cast<const CSXX_IMAGE_GM uint16_t*>(addr)));
        return T(*reinterpret_cast<const CSXX_IMAGE_GM float*>(addr));
    }
    if (p->bits==32) {
        if (p->kind==1) return T(*reinterpret_cast<const CSXX_IMAGE_GM uint32_t*>(addr));
        return T(*reinterpret_cast<const CSXX_IMAGE_GM int32_t*>(addr));
    }
    if (p->kind==1) {
        int v = p->bits==8 ? int(*reinterpret_cast<const CSXX_IMAGE_GM uint8_t*>(addr))
                           : int(*reinterpret_cast<const CSXX_IMAGE_GM uint16_t*>(addr));
        return p->readMode==1 ? T(float(v)/(p->bits==8 ? 255.f : 65535.f)) : T(v);
    }
    int v = p->bits==8 ? int(*reinterpret_cast<const CSXX_IMAGE_GM int8_t*>(addr))
                       : int(*reinterpret_cast<const CSXX_IMAGE_GM int16_t*>(addr));
    if (p->readMode!=1) return T(v);
    float q = float(v)/(p->bits==8 ? 127.f : 32767.f);
    return T(q < -1.f ? -1.f : q);
}

// Integer border components use the bit representation of the float field.
template<class T>
CSXX_IMAGE_INLINE T csxx_image_border(CsxxImageRef p) {
    float color=p->border;
    return __builtin_bit_cast(T,color);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_image_point(CsxxImageRef p, const CsxxImageLevel& s, int x, int y, int z) {
    x=csxx_image_axis(x,s.width,p->xMode);
    y=csxx_image_axis(y,s.height,p->yMode);
    z=p->layered ? p->minLayer+csxx_image_limit(z,p->layers) : csxx_image_axis(z,s.depth,p->zMode);
    if (x<0 || y<0 || z<0) return csxx_image_border<T>(p);
    return csxx_image_load<T>(p,s.base+(uint64_t(z)*s.height+y)*s.pitch+uint64_t(x)*p->element);
}

CSXX_IMAGE_INLINE int csxx_image_floor(float x) {
    // Guard casts of infinities, NaN and values outside signed int32.
    if (!(x>=-2147483520.f)) return -2147483520;
    if (x>2147483520.f) return 2147483520;
    const int i=int(x);
    return float(i)>x ? i-1 : i;
}
CSXX_IMAGE_INLINE float csxx_image_weight(float x,int i) {
    // CUDA texture interpolation has eight fractional weight bits.
    const float f=(x-float(i))*256.f;
    return !(f>0.f) ? 0.f : f>=256.f ? 1.f : float(int(f+.5f))*(1.f/256.f);
}
CSXX_IMAGE_INLINE float csxx_image_blend(float a,float b,float weight) {
    if (weight==0.f) return a;
    if (weight==1.f) return b;
    return (1.f-weight)*a+weight*b;
}

template<class T,int Rank>
CSXX_IMAGE_INLINE T csxx_image_sample(CsxxImageRef p,int level,float x,float y,float z,int layer) {
    const CsxxImageLevel s=csxx_image_level(p,level);
    if (p->normalized) {
        x*=s.width;
        y*=s.height;
        z*=s.depth;
    }
    if (!p->filter) {
        return csxx_image_point<T>(p,s,csxx_image_floor(x),Rank>=2 ? csxx_image_floor(y) : 0,
                                   Rank==3 ? csxx_image_floor(z) : layer);
    }
    x-=.5f; y-=.5f; z-=.5f;
    const int a=csxx_image_floor(x), b=Rank>=2 ? csxx_image_floor(y) : 0;
    const int c=Rank==3 ? csxx_image_floor(z) : layer;
    float planes[2];
    for (int k=0; k<(Rank==3 ? 2 : 1); ++k) {
        float rows[2];
        for (int j=0; j<(Rank>=2 ? 2 : 1); ++j) {
            const float lo=csxx_image_point<float>(p,s,a,b+j,c+k);
            const float hi=csxx_image_point<float>(p,s,a+1,b+j,c+k);
            rows[j]=csxx_image_blend(lo,hi,csxx_image_weight(x,a));
        }
        planes[k]=Rank>=2 ? csxx_image_blend(rows[0],rows[1],csxx_image_weight(y,b)) : rows[0];
    }
    return T(Rank==3 ? csxx_image_blend(planes[0],planes[1],csxx_image_weight(z,c)) : planes[0]);
}

template<class T,int Rank>
CSXX_IMAGE_INLINE T csxx_image_tex(uint64_t handle,float x,float y,float z,int layer,float level) {
    const auto p=reinterpret_cast<CsxxImageRef>(handle);
    const int last=p->lastLevel-p->firstLevel;
    if (!last) return csxx_image_sample<T,Rank>(p,p->firstLevel,x,y,z,layer);
    float l=level+p->bias;
    if (l<p->minClamp) l=p->minClamp;
    if (l>p->maxClamp) l=p->maxClamp;
    if (!(l>0.f)) l=0.f;
    if (l>=float(last)) l=float(last);
    const int k=csxx_image_floor(p->mipFilter ? l : l+.5f);
    const T a=csxx_image_sample<T,Rank>(p,p->firstLevel+k,x,y,z,layer);
    if (!p->mipFilter || k==last) return a;
    const T b=csxx_image_sample<T,Rank>(p,p->firstLevel+k+1,x,y,z,layer);
    return T(csxx_image_blend(float(a),float(b),csxx_image_weight(l,k)));
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex1Dfetch(uint64_t handle, int x) {
    const auto p=reinterpret_cast<CsxxImageRef>(handle);
    return csxx_image_point<T>(p,csxx_image_level(p,0),x,0,0);
}

// Surface addressing uses a byte offset for X, not a texel index.
CSXX_IMAGE_INLINE uint64_t csxx_image_surface(uint64_t handle, int x, int y, int z, int mode) {
    const auto p=reinterpret_cast<CsxxImageRef>(handle);
    int col=x/4;
    if (x<0 || x%4 || col>=p->width || y<0 || y>=p->height || z<0 || z>=p->depth) {
        if (mode==0) return 0;
        if (mode!=1 || x%4) {
#if defined(CSXX_IMAGE_CPU)
            throw csxx_cpu::Diverged{};
#else
            __builtin_trap();
#endif
        }
        col=csxx_image_limit(col,p->width);
        y=csxx_image_limit(y,p->height);
        z=csxx_image_limit(z,p->depth);
    }
    return p->address+(uint64_t(z)*p->height+y)*p->pitch+uint64_t(col)*4;
}

template<class T>
CSXX_IMAGE_INLINE T csxx_image_read(uint64_t handle,int x,int y,int z,int mode) {
    const auto a=csxx_image_surface(handle,x,y,z,mode);
    return a ? *reinterpret_cast<CSXX_IMAGE_GM T*>(a) : T(0);
}
template<class T>
CSXX_IMAGE_INLINE void csxx_image_write(T v,uint64_t handle,int x,int y,int z,int mode) {
    const auto a=csxx_image_surface(handle,x,y,z,mode);
    if (a) *reinterpret_cast<CSXX_IMAGE_GM T*>(a)=v;
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex1D(uint64_t t, float x) {
    return csxx_image_tex<T,1>(t,x,0.f,0.f,0,0.f);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex1DLod(uint64_t t, float x, float level) {
    return csxx_image_tex<T,1>(t,x,0.f,0.f,0,level);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_surf1Dread(uint64_t s, int x, int mode=2) {
    return csxx_image_read<T>(s,x,0,0,mode);
}

template<class T>
CSXX_IMAGE_INLINE void csxx_surf1Dwrite(T v, uint64_t s, int x, int mode=2) {
    csxx_image_write<T>(v,s,x,0,0,mode);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex1DLayered(uint64_t t, float x, int layer) {
    return csxx_image_tex<T,1>(t,x,0.f,0.f,layer,0.f);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex1DLayeredLod(uint64_t t, float x, int layer, float level) {
    return csxx_image_tex<T,1>(t,x,0.f,0.f,layer,level);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_surf1DLayeredread(uint64_t s, int x, int layer, int mode=2) {
    return csxx_image_read<T>(s,x,0,layer,mode);
}

template<class T>
CSXX_IMAGE_INLINE void csxx_surf1DLayeredwrite(T v, uint64_t s, int x, int layer, int mode=2) {
    csxx_image_write<T>(v,s,x,0,layer,mode);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex2D(uint64_t t, float x, float y) {
    return csxx_image_tex<T,2>(t,x,y,0.f,0,0.f);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex2DLod(uint64_t t, float x, float y, float level) {
    return csxx_image_tex<T,2>(t,x,y,0.f,0,level);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_surf2Dread(uint64_t s, int x, int y, int mode=2) {
    return csxx_image_read<T>(s,x,y,0,mode);
}

template<class T>
CSXX_IMAGE_INLINE void csxx_surf2Dwrite(T v, uint64_t s, int x, int y, int mode=2) {
    csxx_image_write<T>(v,s,x,y,0,mode);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex2DLayered(uint64_t t, float x, float y, int layer) {
    return csxx_image_tex<T,2>(t,x,y,0.f,layer,0.f);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex2DLayeredLod(uint64_t t, float x, float y, int layer, float level) {
    return csxx_image_tex<T,2>(t,x,y,0.f,layer,level);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_surf2DLayeredread(uint64_t s, int x, int y, int layer, int mode=2) {
    return csxx_image_read<T>(s,x,y,layer,mode);
}

template<class T>
CSXX_IMAGE_INLINE void csxx_surf2DLayeredwrite(T v, uint64_t s, int x, int y, int layer, int mode=2) {
    csxx_image_write<T>(v,s,x,y,layer,mode);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex3D(uint64_t t, float x, float y, float z) {
    return csxx_image_tex<T,3>(t,x,y,z,0,0.f);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_tex3DLod(uint64_t t, float x, float y, float z, float level) {
    return csxx_image_tex<T,3>(t,x,y,z,0,level);
}

template<class T>
CSXX_IMAGE_INLINE T csxx_surf3Dread(uint64_t s, int x, int y, int z, int mode=2) {
    return csxx_image_read<T>(s,x,y,z,mode);
}

template<class T>
CSXX_IMAGE_INLINE void csxx_surf3Dwrite(T v, uint64_t s, int x, int y, int z, int mode=2) {
    csxx_image_write<T>(v,s,x,y,z,mode);
}

#undef CSXX_IMAGE_INLINE
#undef CSXX_IMAGE_GM
#undef CSXX_IMAGE_CPU
