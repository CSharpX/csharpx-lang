// Run generated A2/A3 scalar and DMA code with reversed AIV scheduling.
#include <cassert>
#include <cmath>
#include <cstdint>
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
#define csxx_aiv_sqrtf(x,lane) std::sqrt(x)
#define csxx_aiv_copysignf(x,y,lane) std::copysign(x,y)
#define csxx_aiv_fabsf(x,lane) std::fabs(x)
#define csxx_aiv_logf(x,lane) std::log(x)
#include "update.hpp"

constexpr int B = 513, N = B*4;
static __gm__ float x[N+1], a[N+1], y[N+1], tau[N+1], r[N+1], signs[N+1];
static __gm__ int info[B+1], pivots[2*B+1];
static bool near(float u, float v) { return std::fabs(u-v) < 3e-5f; }

// Exercise the projection actually emitted by the device compiler. Every
// fourth element is a hole and the inner axis runs in reverse. Read and
// write different physical extents with a nonzero packed offset.
template<class T, class Kernel>
void check_projection(int cores, Kernel kernel) {
    constexpr int P=3*B, K=P+7;
    static __gm__ T src[N+1], packed[K+1], restored[N+1];
    for (int i=0;i<=N;i++) { src[i]=T(i*17); restored[i]=T(55); }
    for (int i=0;i<=K;i++) packed[i]=T(77);
    distributed(cores,P,kernel,src,packed,N,K,2,5,P,3,B,1,-1,4,0,0,false,91,1,1,17,1,1);
    for (int i=0;i<P;i++) assert(packed[5+i]==src[4*(i/3)+2-i%3]);
    assert(packed[4]==T(77) && packed[5+P]==T(77) && packed[K]==T(77));
    distributed(cores,P,kernel,packed,restored,K,N,2,5,P,3,B,1,-1,4,0,0,true,91,1,1,17,1,1);
    for (int i=0;i<N;i++) assert(restored[i]==(i%4==3 ? T(55) : src[i]));
    assert(restored[N]==T(55));
}

template<class T, class Kernel>
void check_pair_projection(int cores, Kernel kernel) {
    constexpr int P=3*B, K=P+7;
    constexpr T sign=T(1)<<(sizeof(T)*8-1);
    static __gm__ T src[2*N+1], packed[2*K+1], restored[2*N+1];
    for (int lanes : {1,2}) {
        for (int i=0;i<=2*N;i++) { src[i]=T(i*17)^(i%5 ? sign : T(0)); restored[i]=T(55); }
        for (int i=0;i<=2*K;i++) packed[i]=T(77);
        distributed(cores,lanes*P,kernel,src,packed,lanes*N,lanes*K,2,5,P,3,B,1,-1,4,0,0,lanes==2,true,false,91,1,1,17,1,1);
        for (int i=0;i<P;i++) for (int lane=0;lane<lanes;lane++) {
            T bits=src[lanes*(4*(i/3)+2-i%3)+lane];
            assert(packed[lanes*(5+i)+lane]==(bits^(lane==lanes-1 ? sign : T(0))));
        }
        assert(packed[5*lanes-1]==T(77) && packed[(5+P)*lanes]==T(77) && packed[lanes*K]==T(77));
        distributed(cores,lanes*P,kernel,packed,restored,lanes*K,lanes*N,2,5,P,3,B,1,-1,4,0,0,lanes==2,true,true,91,1,1,17,1,1);
        for (int i=0;i<lanes*N;i++) assert(restored[i]==((i/lanes)%4==3 ? T(55) : src[i]));
        assert(restored[lanes*N]==T(55));
    }
}

void check_fourier(int cores) {
    constexpr int L=6*B;
    static __gm__ float src[2*L+1], tmp[2*L+1], dst[2*L+1], roots[13];
    const double omega=-std::acos(-1.0)/3;
    for (int j=0;j<6;j++) {
        roots[2*j]=float(std::cos(omega*j));
        roots[2*j+1]=float(std::sin(omega*j));
    }
    for (int i=0;i<2*L;i++) src[i]=float(i%19-8)/3;
    src[2*L]=tmp[2*L]=dst[2*L]=roots[12]=-55;
    // Fewer lanes than jobs forces a second grid-stride iteration.
    distributed(cores,2*L,partitioned_FourierStage,src,roots,tmp,6,1,2,L,1.0f,41,1,1,19,1,1);
    distributed(cores,2*L,partitioned_FourierStage,tmp,roots,dst,6,2,3,L,0.5f,41,1,1,19,1,1);
    for (int j=0;j<L;j++) {
        double re=0, im=0;
        for (int k=0;k<6;k++) {
            double x=src[2*((j/6)*6+k)], y=src[2*((j/6)*6+k)+1];
            double c=std::cos(omega*k*(j%6)), s=std::sin(omega*k*(j%6));
            re+=x*c-y*s;
            im+=x*s+y*c;
        }
        assert(near(dst[2*j],0.5*re) && near(dst[2*j+1],0.5*im));
    }
    assert(src[2*L]==-55 && tmp[2*L]==-55 && dst[2*L]==-55 && roots[12]==-55);
}

// Count DataCopyPad calls and payload, including the final tail flush.
// Unit twiddles isolate indexing and make the expected result exact.
template<class Kernel>
void check_butterfly_traffic(Kernel kernel, size_t reads, size_t stores, size_t bytes) {
    constexpr int L=2048;
    static __gm__ float src[2*L+1], roots[2*L+1], dst[2*L+1];
    for (int i=0;i<2*L;i++) {
        src[i]=float(i);
        roots[i]=float(1-i%2);
        dst[i]=-55;
    }
    src[2*L]=roots[2*L]=dst[2*L]=-55;
    distributed(1,2*L,kernel,src,roots,dst,L,L/2,2,L,1.0f,4,1,1,256,1,1);
    for (int i=0;i<L;i++) {
        assert(dst[i]==float(2*i+L) && dst[i+L]==float(-L));
    }
    assert(src[2*L]==-55 && roots[2*L]==-55 && dst[2*L]==-55);
    assert(AscendC::bytes==9216);
    assert(AscendC::transfers(roots).loads==2);
    assert(AscendC::transfers(roots).load_bytes==8192);
    assert(AscendC::transfers(src).loads==reads-2);
    assert(AscendC::transfers(src).load_bytes==bytes-8192);
    assert(AscendC::transfers(dst).writes==stores);
    assert(AscendC::transfers(dst).load_bytes==0);
    assert(AscendC::loads==reads && AscendC::writes==stores);
    assert(AscendC::load_bytes==bytes && AscendC::write_bytes==2*L*sizeof(float));
}

int main() {
    check_butterfly_traffic(partitioned_SingleWindow,2050,2048,8396800);
    check_butterfly_traffic(partitioned_FourierStage,10,32,24576);
    AscendC::updates=true;
    for (int j=0;j<=N;j++) a[j]=-55;
    distributed(1,4,partitioned_WindowOverwrite,a,2050,1,1,1,1,1,1);
    assert(a[1]==6 && a[2]==3 && a[3]==4 && a[2049]==7);
    assert(a[0]==-55 && a[4]==-55 && a[2048]==-55 && a[2050]==-55);
    for (int cores : {1, 2, 7, 32}) {
        AscendC::updates=false;
        check_projection<uint8_t>(cores,partitioned_Gather8);
        check_projection<uint16_t>(cores,partitioned_Gather16);
        check_projection<uint32_t>(cores,partitioned_Gather32);
        check_projection<uint64_t>(cores,partitioned_Gather64);
        check_pair_projection<uint32_t>(cores,partitioned_GatherLanes32);
        check_pair_projection<uint64_t>(cores,partitioned_GatherLanes64);
        check_fourier(cores);
        AscendC::updates=true;
        // Non-unit grid stride and short last block. A read page crosses
        // several cores' disjoint ranges, including interleaved RHS columns.
        for (int i=0;i<N;i++) x[i]=float(i);
        x[N]=a[N]=y[N]=tau[N]=r[N]=signs[N]=-55;
        info[B]=pivots[2*B]=-55;
        distributed(cores,N,partitioned_Mutate,x,N,(N+16)/17,1,1,17,1,1);
        for (int i=0;i<N;i++) assert(x[i]==3*i+3);
        for (int i=0;i<N;i++) x[i]=float(i);
        distributed(cores,5,partitioned_PageUpdate,x,N,1,1,1,1,1,1);
        for (int i=0;i<N;i++) {
            int expected = i==1 ? 2052 : i==2 ? 2050 : i==1024 ? 1027 :
                           i==1025 ? 2 : i==2049 ? 1029 : i;
            assert(x[i]==expected);
        }
        for (int i=0;i<N;i+=4) {
            x[i]=4; x[i+1]=2; x[i+2]=2; x[i+3]=5;
            r[i]=1; r[i+1]=0; r[i+2]=0; r[i+3]=1;
        }
        distributed(cores,N+B,partitioned_CholeskyFactor,x,a,info,2,B,37,1,1,3,1,1);
        for (int i=0;i<N;i+=4)
            assert(info[i/4]==0 && a[i]==2 && a[i+1]==0 && a[i+2]==1 && a[i+3]==2);
        distributed(cores,N,partitioned_TriangularSolve,a,r,y,2,2,2*B,false,false,false,false,2*B,1,1,1,1,1);
        for (int i=0;i<N;i+=4)
            assert(y[i]==.5f && y[i+1]==0 && y[i+2]==-.25f && y[i+3]==.5f);
        distributed(cores,N+3*B,partitioned_LUFactor,x,a,pivots,info,2,2,2,B,true,37,1,1,2,1,1);
        for (int i=0;i<N;i+=4) {
            assert(info[i/4]==0 && a[i]==4 && a[i+1]==2 && a[i+2]==.5f && a[i+3]==4);
            assert(pivots[i/2]==1 && pivots[i/2+1]==2);
        }
        distributed(cores,2*B,partitioned_Determinant,a,pivots,y,signs,2,B,true,B,1,1,1,1,1);
        for (int i=0;i<B;i++) {
            assert(signs[i]==1 && near(y[i],std::log(16.f)));
            pivots[2*i]=2;
        }
        distributed(cores,N,partitioned_PivotRows,x,pivots,a,2,2,2,2*B,false,false,2*B,1,1,1,1,1);
        for (int i=0;i<N;i+=4)
            assert(a[i]==2 && a[i+1]==5 && a[i+2]==4 && a[i+3]==2);
        distributed(cores,N+2*B,partitioned_QRFactor,x,a,tau,2,2,2,B,B,1,1,1,1,1);
        for (int i=0;i<N;i+=4) {
            r[i]=a[i]; r[i+1]=a[i+1]; r[i+2]=0; r[i+3]=a[i+3];
        }
        distributed(cores,N,partitioned_ApplyReflectors,a,tau,r,y,2,2,2,2,2*B,false,2*B,1,1,1,1,1);
        for (int i=0;i<N;i++) assert(near(y[i],x[i]));
        distributed(cores,2*N+3*B,partitioned_JacobiSvd,x,a,tau,y,info,2,2,2,B,37,1,1,3,1,1);
        for (int i=0;i<N;i+=4) {
            assert(info[i/4]==0 && near(tau[i/2],(9.f+std::sqrt(17.f))/2.f));
            assert(near(tau[i/2+1],(9.f-std::sqrt(17.f))/2.f));
            for (int j=0;j<2;j++)
                for (int k=0;k<2;k++) {
                    float value = a[i+j*2]*tau[i/2]*y[i+k*2] +
                                  a[i+j*2+1]*tau[i/2+1]*y[i+k*2+1];
                    assert(near(value,x[i+j*2+k]));
                }
        }
        for (bool upper : {false,true}) {
            // Poison only the triangle that the operation should ignore.
            for (int i=0;i<N;i+=4) {
                x[i+1]=upper ? 2 : NAN;
                x[i+2]=upper ? NAN : 2;
            }
            distributed(cores,2*N+3*B,partitioned_JacobiEigh,x,a,tau,y,info,2,upper,B,37,1,1,3,1,1);
            for (int i=0;i<N;i+=4) {
                assert(info[i/4]==0 && near(tau[i/2],(9.f-std::sqrt(17.f))/2.f));
                assert(near(tau[i/2+1],(9.f+std::sqrt(17.f))/2.f));
                for (int j=0;j<2;j++) {
                    float l=tau[i/2+j], u=y[i+j], v=y[i+2+j];
                    assert(near(4*u+2*v,l*u) && near(2*u+5*v,l*v));
                    assert(near(u*u+v*v,1.0f));
                }
            }
        }
        for (int i=0;i<N;i+=4) {
            x[i]=0; x[i+1]=NAN; x[i+2]=2; x[i+3]=0;
            r[i]=1; r[i+1]=0; r[i+2]=0; r[i+3]=1;
        }
        distributed(cores,N+3*B,partitioned_LDLFactor,x,a,pivots,info,2,B,37,1,1,3,1,1);
        for (int i=0;i<N;i+=4) {
            assert(info[i/4]==0 && pivots[i/2]==-2 && pivots[i/2+1]==-2);
            assert(a[i]==0 && a[i+1]==0 && a[i+2]==2 && a[i+3]==0);
        }
        for (bool shared : {false,true}) {
            distributed(cores,N+B,partitioned_LDLSolve,a,pivots,r,y,info,2,2,2*B,shared,shared,2*B,1,1,1,1,1);
            for (int i=0;i<N;i+=4)
                assert(info[i/4]==0 && y[i]==0 && y[i+1]==.5f && y[i+2]==.5f && y[i+3]==0);
        }
        pivots[0]=INT32_MIN;
        pivots[2*B-1]=2;
        distributed(cores,N+B,partitioned_LDLSolve,a,pivots,r,y,info,2,2,2*B,false,true,2*B,1,1,1,1,1);
        for (int i=0;i<B;i++) assert(info[i]==(i==0 || i==B-1));
        assert(x[N]==-55 && a[N]==-55 && y[N]==-55 && tau[N]==-55 && r[N]==-55 && signs[N]==-55);
        assert(info[B]==-55 && pivots[2*B]==-55);
    }
}
