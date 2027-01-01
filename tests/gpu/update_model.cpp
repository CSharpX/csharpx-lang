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

int main() {
    AscendC::updates = true;
    for (int cores : {1, 2, 7, 32}) {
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
