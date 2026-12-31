// Host model of the generated Ascend entry. Keep Clang's private vs GM
// address-space distinction for the AIV lane loop. The vendor launch
// syntax and synchronization intrinsics require a separate SDK check.
#include <cstdint>
#include <cassert>
#define __aicore__
#define __global__
#define __vector__
#ifdef MODEL_AIV
#define __gm__ __attribute__((address_space(1)))
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
#else
#define __gm__
struct Dim { int x, y, z; };
Dim blockIdx, threadIdx, blockDim = {4, 2, 1};
#endif
#include "descriptor.hpp"
static __gm__ int32_t data[44];

static void paint(bool active, int64_t tag) {
#ifdef MODEL_AIV
    serial_Paint(data+1, 2,13,2,3,5,-7,active,0x4000,tag, 2,2,1,4,2,1);
#else
    for (blockIdx.x = 0; blockIdx.x < 2; ++blockIdx.x)
        for (blockIdx.y = 0; blockIdx.y < 2; ++blockIdx.y)
            for (threadIdx.y = 0; threadIdx.y < 2; ++threadIdx.y)
                for (threadIdx.x = 0; threadIdx.x < 4; ++threadIdx.x)
                    gpu_Paint(data+1, 2,13,2,3,5,-7,active,0x4000,tag);
#endif
}

int main() {
    for (int i = 0; i < 44; ++i) data[i] = 0x123456;
    paint(false, 4294967297LL);
    paint(true, 1);
    for (int i = 0; i < 44; ++i) assert(data[i] == 0x123456);
    paint(true, 4294967297LL);
    for (int i = 0; i < 44; ++i) {
        int actual = data[i];
        int expected = 0x123456;
        for (int y = 0; y < 3; ++y)
            for (int x = 0; x < 5; ++x)
                if (i == 3 + 13*y + 2*x) expected = 2*x + 20*y - 7;
        assert(actual == expected);
    }
}
