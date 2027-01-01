// Reorder the physical cores and check every FP64 result and guard word.
#include <cassert>
#include <cmath>
#include <cstdint>
#include <random>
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
#include "binary64_block.hpp"

int main() {
    constexpr int N=4099;
    static __gm__ uint64_t input[2*N], output[8*N+1];
    constexpr uint64_t guard=0x7ff0000000000042ull;
    output[8*N]=guard;
    std::mt19937_64 rng(632);
    for (int i=0;i<2*N;++i) input[i]=rng();
    input[0]=0; input[1]=1ull<<63;
    input[2]=1; input[3]=2;
    input[4]=guard;
    for (int cores : {1,2,7,32}) {
        distributed(cores,8*N,partitioned_Binary64,input,output,N,2*N,8*N,
                    __builtin_bit_cast(uint64_t,16777217.0), (N+127)/128,1,1,128,1,1);
        assert(output[8*N]==guard && AscendC::write_bytes==8*N*sizeof(uint64_t));
        for (int i=0;i<N;++i) {
            const uint64_t x=input[2*i], y=input[2*i+1];
            const double a=__builtin_bit_cast(double,x), b=__builtin_bit_cast(double,y);
            const int cmp=(a==b)|((a!=b)<<1)|((a<b)<<2)|((a<=b)<<3)|((a>b)<<4)|((a>=b)<<5);
            const double expected[]={a+b,a-b,a*b,a/b,std::fmod(a,b),-a,a+16777217.,double(cmp)};
            for (int j=0;j<8;++j) {
                const uint64_t actual=output[i*8+j];
                if (j!=5 && std::isnan(expected[j])) assert(std::isnan(__builtin_bit_cast(double,actual)));
                else assert(actual==__builtin_bit_cast(uint64_t,expected[j]));
            }
        }
    }
}
