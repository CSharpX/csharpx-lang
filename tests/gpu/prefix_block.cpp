// Execute the generated AIV code against bounds-checked DMA, in reverse
// core order. Compare against signed C++ ordering and IEEE arithmetic.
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
#include "prefix_block.hpp"

static uint64_t bits(double v) { return __builtin_bit_cast(uint64_t,v); }
static double value(uint64_t v) { return __builtin_bit_cast(double,v); }

static void prefix(int cores, bool maximum) {
    constexpr int rows=37, width=67, n=rows*width;
    static __gm__ uint64_t input[n], output[n+1], grad[n], delta[n+1];
    static __gm__ int64_t indices[n+1];
    const uint64_t guard=0x123456789abcdef0ull;
    output[n]=guard;
    delta[n]=guard;
    indices[n]=-1;
    for (int i=0; i<n; ++i) {
        int j=i%width;
        double x=j==0 ? 0. : j==1 ? -0. : (i*23)%13-6;
        if (i/width%2==0 && (j==30 || j==33)) x=std::numeric_limits<double>::quiet_NaN();
        input[i]=bits(x);
        grad[i]=bits((i%11-5)*0.25);
    }
    distributed(cores,2*n,partitioned_Prefix64,input,output,indices,n,width,0,3,maximum,
                rows,1,1,32,1,1);
    assert(output[n]==guard && indices[n]==-1);
    std::vector<double> reference(n);
    for (int base=0; base<n; base+=width) {
        int best=0;
        for (int j=0; j<width; ++j) {
            double old=value(input[base+best]), next=value(input[base+j]);
            if (std::isnan(next) || (maximum ? next>=old : next<=old)) best=j;
            assert(output[base+j]==input[base+best] && indices[base+j]==best);
            reference[base+best]+=value(grad[base+j]);
        }
    }
    distributed(cores,n,partitioned_PrefixBackward64,grad,indices,delta,n,width,0,
                (n+63)/64,1,1,64,1,1);
    assert(delta[n]==guard);
    for (int i=0; i<n; ++i) assert(delta[i]==bits(reference[i]));
}

static void reduce(int cores) {
    constexpr int width=1027, stride=5, rows=85, n=rows*width, parts=3;
    static __gm__ uint64_t samples[n], tmp[rows*parts], means[rows+1];
    static __gm__ int64_t integers[n];
    static __gm__ uint64_t partial[rows*parts], sums[rows+1];
    means[rows]=sums[rows]=42;
    for (int i=0; i<n; ++i) {
        samples[i]=bits((i%113-56)*0.125);
        integers[i]=i%13==0 ? INT64_MAX : i%11==0 ? INT64_MIN : i%127-63;
    }
    int first=(rows*parts+7)/8, last=(rows+7)/8;
    distributed(cores,rows*parts,partitioned_ReduceF64,samples,tmp,n,rows*parts,width,stride,parts,0,1,first,1,1,8,1,1);
    distributed(cores,rows,partitioned_ReduceF64,tmp,means,rows*parts,rows,parts,1,1,0,width,last,1,1,8,1,1);
    distributed(cores,rows*parts,partitioned_ReduceI64,integers,partial,n,rows*parts,width,stride,parts,0,first,1,1,8,1,1);
    auto signed_partial=reinterpret_cast<__gm__ int64_t*>(partial);
    distributed(cores,rows,partitioned_ReduceI64,signed_partial,sums,rows*parts,rows,parts,1,1,0,last,1,1,8,1,1);
    assert(means[rows]==42 && sums[rows]==42);
    for (int i=0; i<rows; ++i) {
        double sum=0;
        uint64_t modular=0;
        int base=i/stride*width*stride+i%stride;
        for (int j=0; j<width; ++j) {
            sum+=value(samples[base+j*stride]);
            modular+=uint64_t(integers[base+j*stride]);
        }
        assert(means[i]==bits(sum/width) && sums[i]==modular);
    }
}
static void search(int cores) {
    constexpr int rows=35, width=73, queries=17, m=rows*width, n=rows*queries;
    static __gm__ uint64_t bins[m], keys[n];
    static __gm__ int64_t order[m], lower[n+1];
    static __gm__ int32_t upper[n+1];
    static __gm__ uint8_t hits[n+1];
    lower[n]=-1;
    upper[n]=-1;
    hits[n]=41;
    // Signed 64-bit words straddling the exact integer limit of Double.
    for (int row=0; row<rows; ++row) {
        int64_t start=(row%2 ? -9007199254741024LL : 9007199254740992LL)+row*100;
        for (int j=0; j<width; ++j) {
            bins[row*width+j]=uint64_t(start+(width-1-j)/2);
            order[row*width+j]=width-1-j;
        }
        for (int j=0; j<queries; ++j) keys[row*queries+j]=uint64_t(start+3*j-5);
    }
    int blocks=(n+15)/16;
    distributed(cores,n,partitioned_Locate64,bins,keys,order,lower,nullptr,nullptr,
                m,n,width,queries,-64,0,true,false,false,false,false,blocks,1,1,16,1,1);
    distributed(cores,n,partitioned_Locate64,bins,keys,order,nullptr,upper,nullptr,
                m,n,width,queries,-64,0,true,false,false,true,true,blocks,1,1,16,1,1);
    distributed(cores,n,partitioned_Locate64,bins,keys,nullptr,nullptr,nullptr,hits,
                m,n,width,queries,-64,0,false,true,true,false,false,blocks,1,1,16,1,1);
    assert(lower[n]==-1 && upper[n]==-1 && hits[n]==41);
    for (int i=0; i<n; ++i) {
        int less=0, equal=0;
        for (int j=0; j<width; ++j) {
            int64_t key=int64_t(keys[i]), item=int64_t(bins[i/queries*width+j]);
            less+=item<key;
            equal+=item==key;
        }
        assert(lower[i]==less && upper[i]==less+equal && hits[i]==(equal>0));
    }
}

static void bounds(int cores) {
    constexpr int n=66667, capacity=2*((n+255)/256)+1;
    static __gm__ uint64_t keys[n], first[capacity], second[capacity];
    static __gm__ uint32_t numbers[n];
    static __gm__ uint16_t shorts[n];
    static __gm__ uint8_t bytes[n];
    for(int i=0;i<n;i++) {
        keys[i]=(1ull<<53)+i;
        numbers[i]=__builtin_bit_cast(uint32_t,float(i-77));
        shorts[i]=uint16_t(i-7);
        bytes[i]=uint8_t(i);
    }
    keys[851]=1ull<<63;
    keys[n-1]=(1ull<<53)+123457;
    for(int fmt : {-64,-16,-8,-1,2,2}) {
        int size=n;
        auto dst=first;
        auto src=keys;
        for(int pass=0;;pass++) {
            int groups=(size+255)/256;
            dst[2*groups]=27;
            bool tiny=pass==0 && (fmt==-8 || fmt==-1);
            bool narrow=pass==0 && fmt==-16;
            bool single=pass==0 && fmt==2;
            distributed(cores,2*groups,partitioned_BoundsWords,tiny?bytes:nullptr,narrow?shorts:nullptr,
                        single?numbers:nullptr,(!tiny&&!narrow&&!single)?src:nullptr,dst,size,groups,
                        fmt,tiny,narrow,single,(groups+15)/16,1,1,16,1,1);
            assert(dst[2*groups]==27);
            if(groups==1) break;
            src=dst;
            dst=dst==first ? second : first;
            size=2*groups;
        }
        if(fmt==-64) assert(dst[0]==(1ull<<63) && dst[1]==keys[n-1]);
        if(fmt==-16) assert(dst[0]==32768 && dst[1]==32767);
        if(fmt==-8) assert(dst[0]==128 && dst[1]==127);
        if(fmt==-1) assert(dst[0]==0 && dst[1]==255);
        if(fmt==2) {
            if(numbers[n-2]==0x7fc00123u) assert(dst[0]==0x7fc00123u && dst[1]==0x7fc00123u);
            else assert(dst[0]==numbers[0] && dst[1]==numbers[n-1]);
            numbers[n-2]=0x7fc00123u;
        }
    }
}

int main() {
    for (int cores : {1,3,7,32}) {
        prefix(cores,true);
        prefix(cores,false);
        reduce(cores);
        search(cores);
        bounds(cores);
    }
}
