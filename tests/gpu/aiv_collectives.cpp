// Execute the generated serial grid itself. Model only the AIV entry
// instructions and allocation of the on-chip workspace. Distinct Clang
// address spaces catch accidental GM, UB and private pointer conversions.
#include <cassert>
#include <cstdint>
#include <cstring>
#include <initializer_list>
#define __aicore__
#define __global__
#define __vector__
#define __gm__ __attribute__((address_space(1)))
#define __ubuf__ __attribute__((address_space(2)))
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}

namespace AscendC {
enum class TPosition { VECCALC };
alignas(32) static uint8_t memory[65536 + 64];
static int bytes;
struct Tensor { uintptr_t addr; uintptr_t GetPhyAddr() const { return addr; } };
template<TPosition> struct TBuf {
    uintptr_t addr;
    template<class T> Tensor Get() const { return {addr}; }
};
struct TPipe {
    TPipe() {
        bytes = 0;
        std::memset(memory, 0xcd, sizeof(memory));
    }
    template<class T> void InitBuffer(T& buf, int n) {
        assert(n > 0 && n % 32 == 0 && bytes + n <= 65536);
        buf.addr = reinterpret_cast<uintptr_t>(memory + 32 + bytes);
        bytes += n;
    }
    ~TPipe() {
        for (int i = 0; i < 32; ++i)
            assert(memory[i] == 0xcd && memory[32 + bytes + i] == 0xcd);
    }
};
}
#include "aiv_body.hpp"
static __gm__ int32_t out[5122];
static __gm__ int32_t data[1026], pred[1026], total[3];
static __gm__ float keys[1026];

static void mixed(int x, int y, int z) {
    const int n = x*y*z;
    uint32_t bits[1024];
    int yes = 0;
    for (int i = 0; i < n; ++i) {
        out[i+1] = i+1;
        data[i] = 2*i;
        yes += (i % 3) != 0;
        bits[i] = i < 32 && i%3 ? (i%2 ? 0x80000000u : 0u) : 0x7fc00123u;
        keys[i] = __builtin_bit_cast(float, bits[i]);
        pred[i] = -1;
    }
    serial_Mixed(out+1, data, pred, keys, 1,1,1,x,y,z);
    for (int i = 0; i < n; ++i) {
        int sum = 0, values = 0, parity[2] = {};
        uint32_t same = 0, mask = 0;
        for (int j = i & ~31; j < n && (i/32 == j/32); ++j) {
            sum += j+1;
            values += j*2;
            parity[j%2] += j;
            mask |= 1u << (j%32);
            if (bits[j] == bits[i]) same |= 1u << (j%32);
        }
        assert(data[i] == 2*i+1 && out[i+1] == i+1+sum);
        assert(out[n+i+1] == values + parity[i%2] + yes);
        assert(uint32_t(out[2*n+i+1]) == same && pred[i] == (mask == same));
        assert(uint32_t(out[3*n+i+1]) == (mask == same ? mask : 0));
        assert(out[4*n+i+1] == (parity[0] > parity[1] ? parity[0] : parity[1]));
    }
    assert(out[0] == 0 && out[5*n+1] == 0);
    for (int i = 1; i <= 5*n; ++i) out[i] = 0;
}

static void verify(int n) {
    assert(out[0] == 0 && out[n+1] == 0);
    for (int i = 1; i <= n; ++i) {
        assert(out[i] == 1);
        out[i] = 0;
    }
}
int main() {
    // Reach across both lane and block boundaries, including the last
    // block's wraparound. The full 1024-lane case exercises the UB limit.
    for (int bx : {3, 8}) {
        const int n = 2*2*2*bx*4*4;
        serial_Exchange(out+1, 5, true, -7, 2,2,2, bx,4,4);
        assert(out[0] == 0 && out[n+1] == 0);
        for (int i=0; i<n; ++i) {
            assert(out[i+1] == ((i+1) % n)*5 - 7);
            out[i+1] = 0;
        }
    }
    serial_Warp(out+1, 2,1,1, 8,4,2);
    verify(128);
    serial_Groups(out+1, 1,1,1, 37,1,1);
    verify(37);
    serial_Groups(out+1, 2,1,1, 8,4,2);
    verify(128);
    serial_Vote(out+1, 2,1,1, 8,4,2);
    verify(128);
    serial_Vote(out+1, 2,1,1, 32,8,4);
    verify(2048);
    // The second argument overwrites the mask local after the first
    // argument is captured. Use the original mask for every active lane.
    serial_Snapshot(out+1, 1,1,1, 37,1,1);
    for (int i=0; i<37; ++i) {
        assert(out[i+1] == (i<32 ? 33 : 6));
        out[i+1] = 0;
    }
    serial_Recycle(out+1, 2,1,1, 1024,1,1);
    assert(out[0] == 0 && out[2049] == 0);
    for (int i=0; i<2048; ++i) {
        int lane = i % 1024;
        assert(out[i+1] == (lane+3)+(i<1024?1:2)*(lane+5)+lane+6+lane+1);
        out[i+1] = 0;
    }
    mixed(5,3,3);
    mixed(7,3,3);
    mixed(1,1,1);
    mixed(11,3,1);
    mixed(4,4,8);
    mixed(32,8,4);
    mixed(31,3,11);
    serial_Changes(out+1, 2, 5, 1,1,1, 67,1,1);
    for (int i = 0; i < 67; ++i) assert(out[i+1] == 7 + i*2 + 64);
    serial_Rec(out+1, -3, true, 1,1,1, 67,1,1);
    for (int i = 0; i < 67; ++i) assert(out[i+1] == -3 + i + 34 + 1);
    for (int i = 1; i <= 1003; ++i) data[i] = i;
    serial_Sum(data+1, total+1, 1003, 32,1,1, 32,1,1);
    assert(total[0] == 0 && total[1] == 503506 && total[2] == 0);
}
