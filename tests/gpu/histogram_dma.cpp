// Run emitted range guards and the AIV kernels. Only the <<<...>>>
// hardware submission line is removed from each generated wrapper.
#include <cassert>
#include <cmath>
#include <cstdint>
#include <limits>
#include <vector>
#define __gm__ __attribute__((address_space(1)))
#define __global__
#define __vector__
#define __aicore__
#include "block_model.hpp"
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
constexpr int ACL_RT_THREAD_LEVEL=0;
int aclrtGetLastError(int) { return 0; }
#include "histogram_dma.hpp"

static void guards() {
    float data[24]={};
    auto submit=[&](float* x,float* edges,float* w,float* out,int n,int bins,bool explicit_edges,bool weighted) {
        return gpu_launch_HistogramF32(1,1,1,128,1,1,nullptr,x,edges,w,out,n,bins,0,1,explicit_edges,weighted,0);
    };
    // Read-only aliases and adjacent ranges are valid. Optional ranges
    // need no pointer. A single overlapping word must fail before launch.
    assert(submit(data,data+8,data,data+12,8,3,true,true)==0);
    assert(submit(data,nullptr,nullptr,data+8,8,3,false,false)==0);
    assert(submit(data,nullptr,nullptr,data+7,8,3,false,false)==1);
    assert(submit(data,data+8,data,data+11,8,3,true,true)==1);
    assert(submit(data,nullptr,data+10,data+17,8,3,false,true)==1);
    assert(submit(data,nullptr,nullptr,data+10,8,3,true,false)==1);
    assert(submit(data,data,nullptr,data+8,1,INT32_MAX,true,false)==1);
    assert(submit(data,nullptr,nullptr,nullptr,8,3,false,false)==1);
}

static void histogram(int cores, bool weighted) {
    constexpr int n=4103;
    static __gm__ float x[n], w[n], edges[6], out[7];
    float limits[]={-2,-1,0,0,0.5f,2};
    for(int i=0;i<6;i++) edges[i]=limits[i];
    for(int i=0;i<7;i++) out[i]=0;
    out[0]=37; out[6]=-41;
    float expected[5]={};
    int deposits=0;
    for(int i=0;i<n;i++) {
        float v=(i%25-12)*0.25f;
        if(i%23==0) v=std::numeric_limits<float>::quiet_NaN();
        x[i]=v;
        w[i]=(i%13-4)*0.5f;
        if(!(v>=-2 && v<=2)) continue;
        int bin=v<-1 ? 0 : v<0 ? 1 : v<0.5f ? 3 : 4;
        expected[bin]+=weighted ? w[i] : 1.0f;
        deposits++;
    }
    distributed(cores,4,partitioned_HistogramF32,x,edges,weighted?w:nullptr,out+1,n,5,
                0.f,0.f,true,weighted,0,33,1,1,128,1,1);
    assert(AscendC::atomic_writes==size_t(deposits) && AscendC::bytes==3*4096+32);
    for(int i=0;i<5;i++) assert(out[i+1]==expected[i]);
    assert(out[0]==37 && out[6]==-41);
    for(int i=1;i<=5;i++) out[i]=0;
    int equal[4]={};
    for(int i=11;i<n;i++) {
        float v=x[i];
        if(v>=-2 && v<=2) equal[v==2 ? 3 : int(v+2)]++;
    }
    distributed(cores,4,partitioned_HistogramF32,x,nullptr,nullptr,out+1,n,4,
                -2.f,2.f,false,false,11,33,1,1,128,1,1);
    for(int i=0;i<4;i++) assert(out[i+1]==equal[i]);
    assert(out[0]==37 && out[5]==0 && out[6]==-41);
}

static void counts(int cores, int width) {
    constexpr int n=4189, bins=131;
    static __gm__ uint8_t bytes[n];
    static __gm__ uint16_t shorts[n];
    static __gm__ int32_t x[n], counts[bins];
    static __gm__ int64_t y[n], wide[bins+1];
    static __gm__ float weights[n], sums[bins];
    int expected[bins]={};
    float total[bins]={};
    for(int i=0;i<bins;i++) { counts[i]=0; sums[i]=0; }
    wide[bins]=-19;
    for(int i=0;i<n;i++) {
        int b=i%5 ? 2 : i%bins;
        bytes[i]=b; shorts[i]=b; x[i]=b; y[i]=b; weights[i]=(i%8)*0.25f;
        expected[b]++;
        total[b]+=weights[i];
    }
    auto run=[&](bool weighted) {
        distributed(cores,bins,partitioned_BinCount,width==1?bytes:nullptr,width==2?shorts:nullptr,
                    width==4?x:nullptr,width==8?y:nullptr,weighted?weights:nullptr,
                    weighted?nullptr:counts,weighted?sums:nullptr,
                    n,bins,width==1,width==2,width==4,weighted,0,33,1,1,128,1,1);
    };
    run(false);
    assert(AscendC::atomic_writes==n);
    distributed(cores,bins,partitioned_BinCountWiden,counts,wide,bins,0,2,1,1,128,1,1);
    assert(wide[bins]==-19 && AscendC::atomic_writes==0);
    run(true);
    assert(AscendC::atomic_writes==n);
    for(int i=0;i<bins;i++) assert(wide[i]==expected[i] && sums[i]==total[i]);
}

int main() {
    guards();
    for(int cores : {1,3,7,32}) {
        histogram(cores,true);
        histogram(cores,false);
        for(int width : {1,2,4,8}) counts(cores,width);
    }
}
