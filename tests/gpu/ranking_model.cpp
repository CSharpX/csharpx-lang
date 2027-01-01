// Execute emitted AIV lane loops with Clang preserving distinct GM pointers.
#include <algorithm>
#include <cassert>
#include <cmath>
#include <cstdint>
#include <numeric>
#include <vector>
#define __aicore__
#define __global__
#define __vector__
#define __gm__ __attribute__((address_space(1)))
enum class mem_dsb_t { DSB_DDR };
#include "block_model.hpp"
#define csxx_aiv_expf(x, lane) std::exp(x)
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
#include "ranking.hpp"

constexpr int Capacity = 151936;
static __gm__ float input[Capacity], output[Capacity+1], grad[Capacity], delta[Capacity+1];
static __gm__ int32_t even[Capacity], odd[Capacity];
static __gm__ int64_t ids[Capacity+1];

static void check(const std::vector<int>& reference, int width, int n) {
    assert(ids[n] == -77 && output[n] == -77);
    for (int i = 0; i < n; ++i) {
        assert(ids[i] == reference[i]);
        float a = output[i], b = input[reference[i]];
        assert((std::isnan(a) && std::isnan(b)) || (a == b && std::signbit(a) == std::signbit(b)));
        grad[i] = float(i + 1);
    }
    for (int i = 0; i <= width; ++i) delta[i] = -2;
    serial_RankScatter(grad, ids, delta, n, width, n, 0, (n + 255)/256,1,1,256,1,1);
    for (int i = 0; i < width; ++i)
        assert(delta[reference[i]] == (i < n ? float(i+1) : -2));
    assert(delta[width] == -2);
}

static void routing(int depth, int experts) {
    constexpr int rows = 32;
    for (int i = 0; i < rows * depth; ++i) input[i] = 0;
    for (int i = 0; i < rows; ++i) {
        if (depth) input[i * depth + i] = 1;
        for (int j = 0; j < experts; ++j) {
            float v = 1000.f + ((j + i * 3) % experts) * 0.125f;
            if (depth) grad[i * experts + j] = v;
            else input[i * experts + j] = v;
        }
    }
    for (int cores : {1,2,3,7,32}) for (int k : {1, 3, 8}) {
        distributed(cores, 2*rows*k, partitioned_Route, input, grad, output, ids, depth, experts, k, 0, rows,1,1,32,1,1);
        assert(AscendC::writes <= size_t(cores*2 + 2));
        if (depth == 64 && experts == 32)
            assert(AscendC::loads <= size_t(2*rows + 2*cores));
        double denom = 0;
        for (int j = 0; j < k; ++j) denom += std::exp(-j * 0.125);
        for (int i = 0; i < rows; ++i)
            for (int j = 0; j < k; ++j) {
                int column = (experts * 5 - 1 - j - i * 3) % experts;
                assert(ids[i*k+j] == column);
                assert(std::abs(output[i*k+j] - std::exp(-j * 0.125)/denom) < 1e-6);
            }
    }
}

static void experts() {
    constexpr int n=11, d=7, f=13, h=5, k=3, e=37, m=n*k;
    static __gm__ int64_t restore[m+1], offsets[e+2], order[m+1];
    static __gm__ float packed[m*d+1], gate[e*d*f], up[e*d*f], down[e*f*h], hidden[m*f+1], mix[n*d+1];
    for (int i=0;i<n*d;i++) input[i]=float((i*3)%11-5)*.125f;
    for (int i=0;i<m;i++) {
        ids[i]=1+2*((i*i+3*i)%15);
        grad[i]=float(i%k+1)*.125f;
    }
    for (int i=0;i<e*d*f;i++) {
        gate[i]=float((i*5)%17-8)*.125f;
        up[i]=float((i*7)%15-7)*.125f;
    }
    for (int i=0;i<e*f*h;i++) down[i]=float((i*11)%23-11)*.0625f;
    restore[m]=offsets[e+1]=-3;
    packed[m*d]=hidden[m*f]=output[n*h]=mix[n*d]=-77;
    distributed(2, m+e+1, partitioned_ExpertBins, ids,restore,offsets,e,m,false, 2,1,1,32,1,1);
    order[m]=-17;
    distributed(2, 2*m, partitioned_ExpertBins, ids,restore,order,e,m,true, 2,1,1,32,1,1);
    assert(order[m]==-17);
    for (int i=0;i<m;i++) assert(order[restore[i]]==i);
    distributed(1, m*d, partitioned_ExpertPack, input,restore,packed,k,d,m*d, 1,1,1,256,1,1);
    serial_ExpertGateUp(input,ids,order,gate,up,hidden,k,d,f,m*f, 2,1,1,256,1,1);
    serial_ExpertDownMix(hidden,ids,restore,grad,down,output,k,f,h,n*h, 1,1,1,256,1,1);
    distributed(1, n*d, partitioned_ExpertMix, packed,restore,grad,mix,k,d,n*d, 1,1,1,256,1,1);
    assert(restore[m]==-3 && offsets[e+1]==-3 && offsets[e]==m && packed[m*d]==-77);
    assert(hidden[m*f]==-77 && output[n*h]==-77 && mix[n*d]==-77);
    int pos=0;
    for (int a=0;a<e;a++) {
        assert(offsets[a]==pos);
        for (int i=0;i<m;i++) if (ids[i]==a) assert(restore[i]==pos++);
    }
    for (int i=0;i<n*d;i++) assert(mix[i]==.75f*input[i]);
    // Direct double precision reference, in the original token order.
    for (int i=0;i<n;i++) for (int j=0;j<h;j++) {
        double ref=0;
        for (int r=i*k;r<(i+1)*k;r++) for (int a=0;a<f;a++) {
            double g=0,u=0;
            for (int col=0;col<d;col++) {
                int p=(ids[r]*d+col)*f+a;
                g+=input[i*d+col]*gate[p];
                u+=input[i*d+col]*up[p];
            }
            ref+=grad[r]*g/(1+std::exp(-g))*u*down[(ids[r]*f+a)*h+j];
        }
        assert(std::abs(ref-output[i*h+j])<2e-6);
    }
}

static void strips() {
    // Strip tails, jumps between non-adjacent pages, and strips crossing
    // a logical block boundary. Every column has a unique owner.
    constexpr int rows = 7, k = 3;
    static __gm__ int64_t restore[rows*k];
    static __gm__ float weights[rows*k];
    for (int i=0;i<rows*k;i++) {
        restore[i] = rows*k-1-i;
        weights[i] = (i%k+1)*.125f;
    }
    for (int width : {1, 127, 128, 129, 257, 1025, 4097}) {
        int n = rows*width, groups = (n+255)/256;
        for (int i=0;i<k*n;i++) input[i] = (i%73-36)*.125f;
        output[n] = -77;
        for (int cores : {1, 2, 5, 32}) {
            distributed(std::min(cores,groups), n, partitioned_ExpertMix, input,restore,weights,output,
                        k,width,n,groups,1,1,256,1,1);
            for (int i=0;i<n;i++) {
                float expected = 0;
                for (int j=0;j<k;j++) {
                    int r = i/width*k+j;
                    expected += weights[r]*input[restore[r]*width+i%width];
                }
                assert(output[i] == expected);
            }
            assert(output[n] == -77);
            if (width >= 257) assert(AscendC::loads < size_t(n));
        }
    }
}

static void draft_batches() {
    constexpr int rows = 37, width = 4099, offset = 2;
    static __gm__ int64_t proposed[rows];
    static __gm__ uint8_t flags[rows];
    for (int r=0;r<rows;r++) {
        for (int j=0;j<width;j++) input[r*width+j] = j == 3*r ? 10.0f : -20.0f;
        proposed[r] = r%2 ? 3*r : -1;
        ids[r] = -123;
        grad[r] = -123;
        flags[r] = 231;
    }
    for (bool details : {false,true}) {
        distributed(11,(rows-offset)*(details?3:1),partitioned_VerifyDraft,
                    input,proposed,ids,details?grad:nullptr,details?flags:nullptr,width,.8f,details,offset,
                    rows-offset,1,1,32,1,1);
        for (int i=0;i<rows;i++) {
            assert(ids[i] == (i<offset ? -123 : 3*i));
            if (i<offset || !details) {
                assert(flags[i]==231 && grad[i]==-123);
            } else {
                assert(flags[i] == i%2 && std::abs(grad[i] - float(i%2)) < 1e-5f);
            }
        }
    }
}

static void updates() {
    // One empty block, one singleton, and a pair written in source order.
    static __gm__ int32_t runs[]={4,4,5,7,2,0,4}, divisors[]={2,0,2};
    for (int i=0;i<6;i++) {input[i]=float(i+5); grad[i]=float(i+1);}
    serial_AddBlocks(input,grad,runs,output,2,6,.5f, 1,1,1,32,1,1);
    assert(output[0]==5 && output[3]==10 && output[4]==12 && output[5]==14);
    serial_BlockGradient(grad,runs,divisors,output,2,6,true, 1,1,1,32,1,1);
    assert(output[0]==0 && output[3]==0 && output[4]==3 && output[5]==4);
}

static __gm__ float draws[3], probabilities[3];
static __gm__ int64_t proposed[3];
static __gm__ uint8_t accepted[3];

static void sampling(int width) {
    std::vector<int> reference(width);
    std::iota(reference.begin(),reference.end(),0);
    for (int i=0; i<width; ++i)
        input[i] = float((i*31)%53-26)/8;
    std::stable_sort(reference.begin(),reference.end(),
                     [](int a, int b) { return input[a] > input[b]; });
    const int best = reference.front();
    double total = 0;
    std::vector<double> cdf;
    for (int id : reference) {
        total += std::exp(double(input[id]-input[best])/0.75);
        cdf.push_back(total);
    }
    auto order = even;
    auto spare = odd;
    if (width > 256)
        for (int run=1; run<width; run*=2) {
            serial_RankMerge(input,order,spare,width,width,run,true,0,(width+255)/256,1,1,256,1,1);
            std::swap(order,spare);
        }
    for (float p : {0.017f,0.79f,1.0f}) {
        double kept = *std::lower_bound(cdf.begin(),cdf.end(),double(p)*total);
        for (float u : {0.0f,0.37211f,0.993f}) {
            draws[0] = u;
            ids[0] = ids[1] = -22;
            output[width] = -7;
            if (width <= 256)
                distributed(1, 1, partitioned_SampleTopP, input,draws,ids,width,.75f,p,0,1,1,1,32,1,1);
            else
                serial_SampleOrdered(input,order,output,draws,ids,width,.75f,p,0,1,1,1,32,1,1);
            int expected = std::upper_bound(cdf.begin(),cdf.end(),kept*u)-cdf.begin();
            assert(ids[0] == reference[expected] && ids[1] == -22 && output[width] == -7);
        }
    }
    for (int id : {-1,0,width-1,width}) {
        proposed[0] = id;
        probabilities[1] = -1;
        accepted[1] = 243;
        distributed(1, 3, partitioned_VerifyDraft, input,proposed,ids,probabilities,accepted,width,0,true,0,1,1,1,32,1,1);
        bool valid = id >= 0 && id < width;
        assert(ids[0] == (valid ? id : best) && ids[1] == -22);
        assert(bool(accepted[0]) == valid && accepted[1] == 243);
        double sum = 0;
        for (int i=0; i<width; ++i) sum += std::exp(double(input[i]-input[best]));
        double p = valid ? std::exp(double(input[id]-input[best]))/sum : 0;
        assert(std::abs(probabilities[0]-p) < 1e-5 && probabilities[1] == -1);
    }
}

// Compare emitted reverse-gather kernels with a scatter reference.
// Use non-square tiles crossing both UB pages and CUDA block boundaries.
static void spatial_pool(bool adaptive, bool maximum, bool include, int precision) {
    constexpr int H=23, W=35, planes=7, pixels=H*W, n=pixels*planes;
    const int h=adaptive? 29 : (maximum? 11 : 12), w=adaptive? 11 : 18;
    const int patches=h*w, m=planes*patches;
    const int sy=adaptive? 0 : 2, sx=adaptive? 0 : 2;
    const int dy=adaptive || !maximum? 1 : 2;
    const int ky=adaptive? 0 : 3, kx=adaptive? 0 : 2;
    const int py=adaptive? 0 : 1, px=adaptive? 0 : 1;
    const int grid=(m+255)/256, reverse=(n+255)/256;
    auto round=[&](float v) {
        if (precision==1) return csxx_f16_f32(csxx_f32_f16(v));
        if (precision==2) return csxx_bf16_f32(csxx_f32_bf16(v));
        return v;
    };
    for (int i=0;i<n;i++) input[i]=float((73*i+61)%37-18)*.25f;
    if (maximum) input[16]=input[17]=NAN;
    std::vector<float> ref(n,0);
    output[m]=delta[n]=ids[m]=-99;
    distributed(5, maximum ? 2*m : m, partitioned_PoolWindows, input,output,ids,
        1,1,1,1,1,0, H,h,ky,sy,dy,py, W,w,kx,sx,1,px,
        n,m,0,include,maximum,0,-INFINITY, grid,1,1,256,1,1);
    for (int i=0;i<m;i++) {
        grad[i]=float(i%21-10)*.125f;
        const int base=(i/patches)*pixels, y=i%patches/w, x=i%w;
        const int startY=adaptive? y*H/h : y*sy-py, startX=adaptive? x*W/w : x*sx-px;
        const int stopY=adaptive? ((y+1)*H+h-1)/h : startY+ky*dy;
        const int stopX=adaptive? ((x+1)*W+w-1)/w : startX+kx;
        int denom=0, index=-1;
        float sum=0, best=-INFINITY;
        std::vector<int> taps;
        for (int v=startY;v<stopY;v+=dy) for (int u=startX;u<stopX;u++) {
            if (v>=H+py || u>=W+px) continue;
            if (v<0 || u<0 || v>=H || u>=W) { if (include) denom++; continue; }
            int pos=v*W+u;
            float value=input[base+pos];
            taps.push_back(pos);
            denom++;
            sum+=value;
            if (index<0 || value>best || std::isnan(value)) { best=value; index=pos; }
        }
        if (maximum) {
            assert(index>=0 && ids[i]==index);
            assert(output[i]==best || (std::isnan(output[i]) && std::isnan(best)));
            ref[base+index]=round(ref[base+index]+grad[i]);
        } else {
            assert(output[i]==sum/denom);
            for (int p:taps) ref[base+p]=round(ref[base+p]+round(grad[i]/denom));
        }
    }
    distributed(7,n,partitioned_PoolTranspose,grad,ids,delta,
        1,1,1,1,1,0, H,h,ky,sy,dy,py, W,w,kx,sx,1,px,
        m,n,0,include,maximum,0,precision, reverse,1,1,256,1,1);
    for (int i=0;i<n;i++) assert(delta[i]==ref[i]);
    if (maximum) {
        distributed(3,m,partitioned_PoolSelect,delta,ids,output,pixels,patches,n,m,0,grid,1,1,256,1,1);
        for (int i=0;i<m;i++) assert(output[i]==ref[(i/patches)*pixels+ids[i]]);
    }
    assert(output[m]==-99 && ids[m]==-99 && delta[n]==-99);
}

static __gm__ float seeds[64];

// Fractional origins depend on the plane. Compare the bounded reverse
// gather against a scatter over the actual saved winners.
static void fractional_pool(int rank, int precision) {
    const int planes=7, Z=rank==2?1:9, z=rank==2?1:4, kz=rank==2?1:3;
    constexpr int H=17,W=31,h=7,w=13,ky=5,kx=4;
    const int pixels=H*W*Z, patches=h*w*z, n=planes*pixels, m=planes*patches;
    auto round=[&](float v) {
        if (precision==1) return csxx_f16_f32(csxx_f32_f16(v));
        if (precision==2) return csxx_bf16_f32(csxx_f32_bf16(v));
        return v;
    };
    auto start=[&](int i,int src,int dst,int kernel,float sample) {
        if (i==dst-1) return src-kernel;
        float scale=round(float(src-kernel)/(dst-1));
        return int(round(round(i+sample)*scale))-int(round(sample*scale));
    };
    for (int p=0;p<planes*rank;p++) seeds[p]=round(((p*127+33)%256)/256.f);
    for (int i=0;i<n;i++) input[i]=float((83*i+92)%47-18)*.25f;
    input[0]=input[1]=NAN;
    ids[m]=output[m]=delta[n]=-730;
    distributed(5,2*m,partitioned_FractionalWindows,input,output,ids,seeds,
        Z,z,kz,rank==2?1:0,1,0, H,h,ky,0,1,0, W,w,kx,0,1,0,
        n,m,rank,precision,0,-INFINITY,(m+255)/256,1,1,256,1,1);
    std::vector<float> ref(n,0);
    for (int i=0;i<m;i++) {
        int p=i/patches, base=p*pixels;
        int x0=start(i%w,W,w,kx,seeds[p*rank+(rank==2?0:2)]);
        int y0=start((i/w)%h,H,h,ky,seeds[p*rank+1]);
        int z0=start((i/(w*h))%z,Z,z,kz,seeds[p*rank]);
        float best=-INFINITY;
        int winner=-1;
        for (int a=z0;a<z0+kz;a++) for (int b=y0;b<y0+ky;b++) for (int c=x0;c<x0+kx;c++) {
            int index=(a*H+b)*W+c;
            float value=input[base+index];
            if (value>best || std::isnan(value)) { best=value; winner=index; }
        }
        assert(winner==ids[i] && (best==output[i] || (std::isnan(best)&&std::isnan(output[i]))));
        grad[i]=round((i%7-2)*.13f);
        ref[base+winner]=round(ref[base+winner]+grad[i]);
    }
    distributed(7,n,partitioned_PoolTranspose,grad,ids,delta,
        Z,z,kz,rank==2?1:0,1,0, H,h,ky,0,1,0, W,w,kx,0,1,0,
        m,n,0,false,true,0,precision, (n+255)/256,1,1,256,1,1);
    for (int i=0;i<n;i++) assert(delta[i]==ref[i]);
    assert(output[m]==-730 && ids[m]==-730 && delta[n]==-730);
}

// Check partitioned AIV execution with non-divisible lengths, folded
// borders, untouched guards, empty adjoint rows and independently ordered
// cores. The PyTorch suite checks the individual coefficients.
static void resize(int filter, bool corners, int h, int w) {
    constexpr int H=13,W=23,planes=3;
    const int pixels=planes*H*W, size=planes*h*w;
    auto scale=[&](int a,int b) {
        return corners ? (b==1 ? 0.f : float(a-1)/(b-1)) : float(a)/b;
    };
    float sy=scale(H,h), sx=scale(W,w);
    static __gm__ float norm[Capacity];
    int taps=filter>=4 ? w+h : 0;
    norm[taps]=-117;
    if (taps) distributed(3,taps,partitioned_ResizeNormalize,norm,
        H,h,filter,sy,corners,W,w,filter,sx,corners,taps,0,(taps+255)/256,1,1,256,1,1);
    for (int i=0;i<pixels;++i) input[i]=float((7*i+5)%19-9)*.125f;
    for (int i=0;i<size;++i) grad[i]=float((41*i+3)%17-8)*.25f;
    output[size]=delta[pixels]=-119;
    auto windows=[&](bool inverse) {
        int length=inverse ? size : pixels, n=inverse ? pixels : size;
        distributed(5,n,partitioned_ResizeWindows,inverse ? grad : input,inverse ? delta : output,norm,
            1,1,0,1.f,false,H,h,filter,sy,corners,W,w,filter,sx,corners,
            length,n,taps,inverse,0,(n+255)/256,1,1,256,1,1);
    };
    if (filter<2) {
        distributed(7,size,partitioned_ResizeNearest,input,output,1,1,0,1.f,false,
            H,h,filter,sy,false,W,w,filter,sx,false,pixels,size,0,(size+255)/256,1,1,256,1,1);
        for (int i=0;i<size;++i) {
            float shift=filter ? .5f : 0.f;
            int x=int((i%w+shift)*sx), y=int((i/w%h+shift)*sy);
            assert(output[i]==input[(i/(w*h)*H+y)*W+x]);
        }
    } else windows(false);
    windows(true);
    double lhs=0, rhs=0;
    for (int i=0;i<size;++i) lhs+=double(output[i])*grad[i];
    for (int i=0;i<pixels;++i) rhs+=double(input[i])*delta[i];
    assert(std::abs(lhs-rhs)<3e-4);
    for (int i=0;i<pixels;++i) input[i]=1;
    windows(false);
    for (int i=0;i<size;++i) assert(std::abs(output[i]-1)<1e-5f);
    assert(output[size]==-119 && delta[pixels]==-119 && norm[taps]==-117);
}

static void resize_bytes() {
    constexpr int planes=173, n=3*planes;
    static __gm__ uint8_t bytes[planes*4], image[n+1];
    static __gm__ int32_t weights[18];
    const int w[]={0,12,13, 0,13,15, 1,15,16, 0,16,18,
                   16384,8192,8192,16384,8192,8192};
    for (int i=0;i<18;++i) weights[i]=w[i];
    // The central pixel rounds 0.5 up twice. A single final rounding
    // would round 0.25 down and fail this case.
    for (int i=0;i<planes;++i) bytes[4*i+1]=1;
    image[n]=254;
    distributed(3,n,partitioned_ResizeBytes,bytes,image,weights,
        1,1,0,1.f,false,2,1,2,2.f,false,2,3,2,2.f/3,false,
        planes*4,n,18,14,14,0,3,1,1,256,1,1);
    for (int i=0;i<n;++i) assert(image[i]==(i%3!=0));
    assert(image[n]==254);
}

static __gm__ float coords[4096], dcoords[4096];

static void grid_sample(int rank,int mode,int pad,bool align) {
    constexpr int B=2,C=3,H=7,W=9,P=173,M=B*C*P;
    int D=rank==2?1:5, N=B*C*D*H*W, Q=B*P*rank;
    int length=D*H*W*(rank+1);
    output[length]=-11;
    distributed(3,length,partitioned_GridBasis,output,rank,D,H,W,align,0,length,0,
                (length+255)/256,1,1,256,1,1);
    for (int i=0;i<length;i++) {
        int p=i/(rank+1), axis=i%(rank+1);
        int n=axis==0?W:axis==1?H:D;
        int t=axis==0?p%W:axis==1?p/W%H:p/(H*W);
        double expected=axis==rank?1.:(2.*t-(n-1))/(align?n-1:n);
        assert(std::abs(output[i]-expected)<2e-6);
    }
    assert(output[length]==-11);
    for (int i=0;i<N;i++) { input[i]=(i%29-13)*.125f; delta[i]=0; }
    for (int i=0;i<Q;i++) coords[i]=((i*23)%61-30)*.113f;
    coords[0]=.23f; coords[1]=-.43f; coords[2]=.19f;
    for (int i=0;i<M;i++) grad[i]=(i%13-6)*.125f;
    output[M]=delta[N]=dcoords[Q]=-21;
    auto run=[&]() {
        distributed(5,M,partitioned_GridValues,input,coords,output,
            rank,C,P,W,H,D,mode,pad,align,N,Q,M,0,(M+255)/256,1,1,256,1,1);
    };
    run();
    serial_GridImageGradient(grad,coords,delta,rank,C,P,W,H,D,mode,pad,align,
                             N,Q,M,0,(M+255)/256,1,1,256,1,1);
    distributed(7,Q,partitioned_GridCoordinateGradient,input,coords,grad,dcoords,
        rank,C,P,W,H,D,mode,pad,align,N,Q,M,0,(B*P+255)/256,1,1,256,1,1);
    double left=0,right=0;
    for (int i=0;i<M;i++) left+=double(output[i])*grad[i];
    for (int i=0;i<N;i++) right+=double(input[i])*delta[i];
    assert(std::abs(left-right)<5e-5);
    if (!mode) {
        for (int i=0;i<Q;i++) assert(dcoords[i]==0);
    } else {
        // Central differences at a point away from integer and clipping boundaries.
        float step=1.f/1024;
        for (int axis=0;axis<rank;axis++) {
            float saved=coords[axis];
            double v[2]={};
            for (int sign=0;sign<2;sign++) {
                coords[axis]=saved+(sign?step:-step);
                run();
                for (int c=0;c<C;c++) v[sign]+=double(output[c*P])*grad[c*P];
            }
            coords[axis]=saved;
            assert(std::abs(dcoords[axis]-(v[1]-v[0])/(2*step))<.01);
        }
    }
    assert(output[M]==-21 && delta[N]==-21 && dcoords[Q]==-21);
}

// Run both physical index widths, optional GM ranges, a tail spanning
// several vector cores, and the private single-core atomic scatter.
static void bags(int mode, int precision, bool narrow, bool fixed) {
    constexpr int B=5, W=131, R=6, N=15, M=B*W, V=R*W;
    static __gm__ uint16_t packed[V];
    static __gm__ float sample[N], ds[N+1];
    static __gm__ int32_t token[N], shortOff[B], winners[M+1], freq[R];
    static __gm__ int64_t off[B];
    const int x[N] = {0,2,2, 1,1,1, 4,5,2, 2,0,3, 4,4,5};
    const int bounds[B+1]={0,3,6,6,11,N};
    const bool weighted=mode==0, scale=mode==1, save=mode==2;
    int stride=fixed?3:0;
    int counts[R]={};
    for (int r=0;r<R;r++) freq[r]=0;
    for (int t=0;t<N;t++) {
        ids[t]=token[t]=x[t];
        sample[t]=(t%7-3)*.25f;
        if (x[t]!=1) counts[x[t]]++;
    }
    for (int i=0;i<B;i++) off[i]=shortOff[i]=bounds[i];
    for (int i=0;i<V;i++) {
        input[i]=float(((i/W)%2)*2-i%5-4);
        packed[i]=precision==1?csxx_f32_f16(input[i]):csxx_f32_bf16(input[i]);
        delta[i]=0;
    }
    for (int i=0;i<M;i++) grad[i]=(i%5-2)*.5f;
    delta[V]=output[M]=ds[N]=-101;
    winners[M]=-102;
    auto wide=narrow?nullptr:ids;
    auto small=narrow?token:nullptr;
    auto wideOffsets=narrow||fixed?nullptr:off;
    auto smallOffsets=narrow&&!fixed?shortOff:nullptr;
    auto full=precision?nullptr:input;
    auto low=precision?packed:nullptr;
    auto weightedInput=weighted?sample:nullptr;
    auto selected=save?winners:nullptr;
    distributed(5,save?2*M:M,partitioned_BagReduce,full,low,wide,small,
        wideOffsets,smallOffsets,weightedInput,output,selected,
        R,W,B,N,1,mode,stride,precision,narrow,weighted,scale,save,0,(M+255)/256,1,1,256,1,1);
    if (scale) {
        serial_BagFrequency(wide,small,freq,R,W,B,N,1,mode,stride,precision,
                            narrow,weighted,scale,save,0,1,1,1,256,1,1);
        for (int i=0;i<R;i++) assert(freq[i]==counts[i]);
    }
    serial_BagScatter(selected,wide,small,wideOffsets,smallOffsets,weightedInput,
        scale?freq:nullptr,grad,delta,R,W,B,N,1,mode,stride,precision,narrow,weighted,
        scale,save,0,(M+255)/256,1,1,256,1,1);
    if (weighted) distributed(3,N,partitioned_BagSampleGrad,full,low,wide,small,
        wideOffsets,smallOffsets,grad,ds,R,W,B,N,1,mode,stride,precision,narrow,
        weighted,scale,save,0,1,1,1,256,1,1);
    float dw[V]={}, dots[N]={};
    for (int b=0;b<B;b++) {
        int start=fixed?3*b:bounds[b], stop=fixed?start+3:bounds[b+1];
        for (int d=0;d<W;d++) {
            float result=0;
            int count=0,winner=-1;
            for (int j=start;j<stop;j++) if (x[j]!=1) {
                float a=input[x[j]*W+d];
                if (save) {
                    if (winner<0||a>result) { result=a; winner=x[j]; }
                } else result+=a*(weighted?sample[j]:1.f);
                count++;
            }
            if (scale&&count) result/=count;
            int pos=b*W+d;
            assert(std::abs(output[pos]-result)<2.e-6f);
            if (save) {
                assert(winners[pos]==winner);
                if (winner>=0) dw[winner*W+d]+=grad[pos];
            } else for (int j=start;j<stop;j++) if (x[j]!=1) {
                int k=x[j]*W+d;
                dw[k]+=scale?grad[pos]/count/counts[x[j]]:grad[pos]*sample[j];
                dots[j]+=grad[pos]*input[k];
            }
        }
    }
    for (int i=0;i<V;i++) assert(std::abs(delta[i]-dw[i])<2.e-6f);
    if (weighted) for (int j=0;j<N;j++) assert(ds[j]==dots[j]);
    assert(output[M]==-101 && delta[V]==-101 && winners[M]==-102 && ds[N]==-101);
}

int main() {
    for (int mode : {0,1,2}) for (int precision : {0,1,2})
        for (bool narrow : {false,true}) for (bool fixed : {false,true})
            bags(mode,precision,narrow,fixed);
    for (int rank : {2,3}) for (int mode : {0,2,3})
        if (rank==2 || mode!=3)
            for (int pad : {0,1,2}) for (bool align : {false,true}) grid_sample(rank,mode,pad,align);
    resize_bytes();
    for (int rank : {2,3}) for (int precision : {0,1,2}) fractional_pool(rank,precision);
    for (int mode=0;mode<6;++mode) {
        resize(mode,false,21,37);
        resize(mode,false,4,7);
        if (mode>=2) resize(mode,true,1,19);
    }
    for (bool adaptive : {false,true}) for (int precision : {0,1,2}) {
        spatial_pool(adaptive,true,false,precision);
        spatial_pool(adaptive,false,true,precision);
        spatial_pool(adaptive,false,false,precision);
    }
    for (int width : {1,7,31,32,33,65,127,129,255,256,257,513,4097,32768,151936})
        sampling(width);
    strips();
    draft_batches();
    updates();
    experts();
    routing(0, 256);
    routing(64, 32);
    for (int width : {1, 3, 8, 9, 31, 32, 33, 63, 257, 1537, Capacity}) {
        for (int i = 0; i < width; ++i) {
            float x = float((i * 23) % 47 - 23);
            if (i % 17 == 2) x = -0.f;
            if (i % 59 == 6) x = 0.f;
            if (i % 97 == 1) x = INFINITY;
            if (i % 29 == 0) x = NAN;
            input[i] = x;
        }
        for (bool high : {true, false}) {
            std::vector<int> reference(width);
            std::iota(reference.begin(), reference.end(), 0);
            std::stable_sort(reference.begin(), reference.end(), [=](int i, int j) {
                float a = input[i], b = input[j];
                if (std::isnan(a) != std::isnan(b)) return high ? std::isnan(a) : std::isnan(b);
                return high ? a > b : a < b;
            });
            for (int k : {1, 7, 8, 9, 15, 17, 32}) {
                if (k > width) continue;
                ids[k] = -77;
                output[k] = -77;
                serial_RowTop(input, output, ids, width, k, 0, high, 0, 1,1,1,32,1,1);
                check(reference, width, k);
            }
            if (width <= 32) continue;
            auto a = even;
            auto b = odd;
            for (int run = 1; run < width; run *= 2) {
                serial_RankMerge(input, a, b, width, width, run, high, 0, (width+255)/256,1,1,256,1,1);
                std::swap(a,b);
            }
            ids[width] = -77;
            output[width] = -77;
            serial_RankPick(input, a, output, ids, width, width, width, 0, 0, (width+255)/256,1,1,256,1,1);
            check(reference, width, width);
        }
    }
}
