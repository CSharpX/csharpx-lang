// The Clang type checker must reject an AIV private pointer used as a GM
// pointer. Only the vendor lane-loop prologue/epilogue are stubbed.
#include <cassert>
#include <cstdint>
#define __aicore__
#define __global__
#define __vector__
#define __gm__ __attribute__((address_space(1)))
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
#include "aiv_body.hpp"
static __gm__ int32_t input[1029];

int main() {
    input[0] = input[1028] = 0x123456;
    for (int i = 0; i < 1027; ++i) input[i + 1] = i * 3 - 5;
    serial_Filter(input + 1, 1027, 5, 1, 1, 256, 1, 1);
    for (int i = 0; i < 1027; ++i) assert(input[i + 1] == i * 4 + 8);
    assert(input[0] == 0x123456 && input[1028] == 0x123456);
}
