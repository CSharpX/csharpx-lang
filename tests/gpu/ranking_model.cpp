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
namespace AscendC {
enum class TPosition { VECCALC };
template<TPosition> struct TBuf {};
struct TPipe {
    template<class T> void InitBuffer(T&, int bytes) { assert(bytes == 64); }
};
}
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
    for (int k : {1, 3, 8}) {
        serial_Route(input, grad, output, ids, depth, experts, k, 0, rows,1,1,32,1,1);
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
    serial_ExpertBins(ids,restore,offsets,e,m,false, 2,1,1,32,1,1);
    order[m]=-17;
    serial_ExpertBins(ids,restore,order,e,m,true, 2,1,1,32,1,1);
    assert(order[m]==-17);
    for (int i=0;i<m;i++) assert(order[restore[i]]==i);
    serial_ExpertPack(input,restore,packed,k,d,m*d, 1,1,1,256,1,1);
    serial_ExpertGateUp(input,ids,order,gate,up,hidden,k,d,f,m*f, 2,1,1,256,1,1);
    serial_ExpertDownMix(hidden,ids,restore,grad,down,output,k,f,h,n*h, 1,1,1,256,1,1);
    serial_ExpertMix(packed,restore,grad,mix,k,d,n*d, 1,1,1,256,1,1);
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

static void updates() {
    // One empty block, one singleton, and a pair written in source order.
    static __gm__ int32_t runs[]={4,4,5,7,2,0,4}, divisors[]={2,0,2};
    for (int i=0;i<6;i++) {input[i]=float(i+5); grad[i]=float(i+1);}
    serial_AddBlocks(input,grad,runs,output,2,6,.5f, 1,1,1,32,1,1);
    assert(output[0]==5 && output[3]==10 && output[4]==12 && output[5]==14);
    serial_BlockGradient(grad,runs,divisors,output,2,6,true, 1,1,1,32,1,1);
    assert(output[0]==0 && output[3]==0 && output[4]==3 && output[5]==4);
    static __gm__ uint32_t values[]={5,6,7,8,9,10}, source[]={1,2,3,4,5,0x7fc01123u}, copied[6];
    serial_Write32(values,source,runs,copied,2,6, 1,1,1,32,1,1);
    assert(copied[0]==5 && copied[3]==4 && copied[4]==5 && copied[5]==0x7fc01123u);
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
                serial_SampleTopP(input,draws,ids,width,.75f,p,0,1,1,1,32,1,1);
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
        serial_VerifyDraft(input,proposed,ids,probabilities,accepted,width,0,true,0,1,1,1,32,1,1);
        bool valid = id >= 0 && id < width;
        assert(ids[0] == (valid ? id : best) && ids[1] == -22);
        assert(bool(accepted[0]) == valid && accepted[1] == 243);
        double sum = 0;
        for (int i=0; i<width; ++i) sum += std::exp(double(input[i]-input[best]));
        double p = valid ? std::exp(double(input[id]-input[best]))/sum : 0;
        assert(std::abs(probabilities[0]-p) < 1e-5 && probabilities[1] == -1);
    }
}

int main() {
    for (int width : {1,7,31,32,33,65,127,129,255,256,257,513,4097,32768,151936})
        sampling(width);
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
