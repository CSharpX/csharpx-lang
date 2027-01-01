// Run emitted CSharpX device code on the host. CUDA and Ascend SIMT
// see the same logical grid. AIV uses the bounds-checked DMA model.
#include <cassert>
#include <cstdint>
#include <vector>
#ifdef MODEL_AIV
#define __gm__ __attribute__((address_space(1)))
#define __vector__
#include "block_model.hpp"
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
#else
#define __gm__
#endif
#ifndef HOST_EXECUTOR
#define __global__
#define __aicore__
#ifndef MODEL_AIV
static struct { int x; } gridDim, blockDim, blockIdx, threadIdx;
#endif
#endif
#include "broadcast_double.hpp"

#if defined(MODEL_AIV) || defined(MODEL_ASCEND)
using Scalar = uint64_t;
#else
using Scalar = double;
#endif
static Scalar encode(double v) { return __builtin_bit_cast(Scalar,v); }
static uint64_t bits(Scalar v) { return __builtin_bit_cast(uint64_t,v); }

// Check both physical matrix layouts against one logical reference. The
// launch has fewer lanes than outputs so it must exercise the grid stride.
static void broadcast(int cores) {
    constexpr int m=3, k=5, n=7, count=2*3*m*n;
    static __gm__ Scalar a[6*m*k], b[6*k*n], c[count+1];
    auto run=[&](int depth, bool a0, bool a1, bool b0, bool b1, bool ta, bool tb) {
        for (int p=0; p<count; ++p) c[p]=encode(1e99);
        c[count]=42;
        auto x=depth ? a : nullptr;
        auto y=depth ? b : nullptr;
#ifdef MODEL_AIV
        distributed(cores,count,partitioned_BroadcastMatmulDouble,x,y,c,m,depth,n,2,3,
                    a0,a1,b0,b1,ta,tb,3,1,1,8,1,1);
        if (!depth) assert(AscendC::loads==0);
#elif defined(HOST_EXECUTOR)
        assert(gpu_launch_BroadcastMatmulDouble(3,1,1,8,1,1,nullptr,x,y,c,m,depth,n,2,3,
                                                a0,a1,b0,b1,ta,tb)==0);
#else
        gridDim.x=3;
        blockDim.x=8;
        for (blockIdx.x=gridDim.x-1; blockIdx.x>=0; --blockIdx.x)
            for (threadIdx.x=blockDim.x-1; threadIdx.x>=0; --threadIdx.x)
                gpu_BroadcastMatmulDouble(x,y,c,m,depth,n,2,3,a0,a1,b0,b1,ta,tb);
#endif
        assert(c[count]==42);
    };
    auto left=[](int i, int j, int row, int d) {
        int t=((i*3+j)*m+row)*k+d;
        return (t%11-5)+(t+1)*0x1p-40;
    };
    auto right=[](int i, int j, int d, int col) {
        return double(((i*3+j)*k*n+d*n+col)%13-6);
    };
    constexpr int shapes[][4]={{2,1,1,3},{1,3,2,1},{2,3,2,1},{2,1,2,3},{1,3,2,3},{2,3,1,3}};
    for (auto [a0,a1,b0,b1] : shapes) for (bool ta : {false,true}) for (bool tb : {false,true}) {
        for (int i=0; i<a0; ++i) for (int j=0; j<a1; ++j)
            for (int r=0; r<m; ++r) for (int d=0; d<k; ++d)
                a[(i*a1+j)*m*k+(ta ? d*m+r : r*k+d)]=encode(left(i,j,r,d));
        for (int i=0; i<b0; ++i) for (int j=0; j<b1; ++j)
            for (int d=0; d<k; ++d) for (int q=0; q<n; ++q)
                b[(i*b1+j)*k*n+(tb ? q*k+d : d*n+q)]=encode(right(i,j,d,q));
        run(k,a0==1,a1==1,b0==1,b1==1,ta,tb);
        int p=0;
        for (int i=0; i<2; ++i) for (int j=0; j<3; ++j)
            for (int r=0; r<m; ++r) for (int q=0; q<n; ++q) {
                double expected=0;
                for (int d=0; d<k; ++d) expected+=left(i%a0,j%a1,r,d)*right(i%b0,j%b1,d,q);
                assert(bits(c[p++])==bits(encode(expected)));
            }
    }
    run(0,false,true,true,false,false,false);
    for (int p=0; p<count; ++p) assert(bits(c[p])==0);
}

int main() {
#ifdef MODEL_AIV
    for (int cores : {1,3,7,32}) broadcast(cores);
#else
    broadcast(1);
#endif
#ifdef HOST_EXECUTOR
    // The unmodified CPU launcher must reject bad spans before dereferencing.
    double a[30], b[105], c[126];
    auto launch=[&](double* left, double* output, int depth, int outer) {
        return gpu_launch_BroadcastMatmulDouble(3,1,1,8,1,1,nullptr,left,b,output,
            3,depth,7,outer,3,false,true,true,false,false,false);
    };
    assert(launch(nullptr,c,5,2)==1);
    assert(launch(a,a+1,5,2)==1);
    assert(launch(a,c,-1,2)==1);
    assert(launch(a,c,5,INT32_MAX)==1);
    assert(launch(a,c,5,-1)==1);
    assert(launch(a,nullptr,5,0)==0);
#endif
}
