#include <cassert>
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
#include "blocks.hpp"

int main() {
    constexpr int rows = 7*3*2, stride = 139, width = 137, n = rows*stride;
    static __gm__ float src[n], dst[n+1];
    for (int i=0; i<n; ++i) src[i] = i * .25f;
    for (int cores : {1,2,3,7,32}) {
        for (int i=0; i<=n; ++i) dst[i] = -91;
        distributed(cores, 0, partitioned_RotateAdd, src,src,dst,width,-1,false,
                    7,3,2,8,2,2);
        distributed(cores, rows*width, partitioned_RotateAdd, src,src,dst,width,stride,true,
                    7,3,2,8,2,2);
        for (int i=0; i<n; ++i) {
            const int row=i/stride, j=i%stride;
            assert(dst[i] == (j<width ? src[i]+src[row*stride+(j+row)%width] : -91));
        }
        assert(dst[n]==-91);
    }
}
