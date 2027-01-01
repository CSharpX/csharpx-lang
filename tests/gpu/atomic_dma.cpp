// Run two concurrent grids of the emitted AIV code. Each physical core
// owns one VECOUT word. Serialize only the modeled GM atomic instruction.
#include <algorithm>
#include <cassert>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <thread>
#include <vector>
#define __aicore__
#define __global__
#define __vector__
#define __gm__ __attribute__((address_space(1)))
enum class mem_dsb_t { DSB_DDR };
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
constexpr int PIPE_ALL=0;

namespace AscendC {
static thread_local int block, cores, op, phase;
static int transfers=0;
static std::mutex bus;
int GetBlockIdx() { return block; }
int GetBlockNum() { return cores; }
enum class TPosition { VECOUT };

template<class T> struct GlobalTensor {
    __gm__ T* ptr=nullptr;
    void SetGlobalBuffer(__gm__ T* p, int n) {
        assert(n==1 && p && !(reinterpret_cast<uintptr_t>(p)%4));
        ptr=p;
    }
};
template<class T> struct LocalTensor {
    uint32_t* payload;
    void SetValue(int index, T v) {
        assert(index==0 && phase==0 && op==0);
        *payload=__builtin_bit_cast(uint32_t,v);
        phase=1;
    }
};
template<TPosition> struct TBuf {
    bool ready=false;
    alignas(32) uint32_t payload[8]{};
    template<class T> LocalTensor<T> Get() { assert(ready); return {payload}; }
};
struct TPipe {
    void InitBuffer(TBuf<TPosition::VECOUT>& buf, int n) {
        assert(n==32 && !buf.ready);
        buf.ready=true;
    }
};
struct DataCopyExtParams { uint32_t count, bytes, src, dst, reserved; };
template<int pipe> void PipeBarrier() {
    static_assert(pipe==PIPE_ALL);
    assert(op==0 && (phase==1 || phase==4));
    phase=phase==1 ? 2 : 0;
}
void enable(int mode) { assert(phase==2 && op==0); op=mode; }
template<class T> void SetAtomicAdd() { enable(1); }
template<class T> void SetAtomicMin() { enable(2); }
template<class T> void SetAtomicMax() { enable(3); }
void SetAtomicNone() { assert(phase==3 && op); op=0; phase=4; }
template<class T> void DataCopyPad(GlobalTensor<T> dst, LocalTensor<T> src, DataCopyExtParams p) {
    static_assert(sizeof(T)==4);
    assert(phase==2 && op && dst.ptr);
    assert(p.count==1 && p.bytes==4 && !p.src && !p.dst && !p.reserved);
    const T v=__builtin_bit_cast(T,*src.payload);
    std::lock_guard<std::mutex> lock(bus);
    const T old=*dst.ptr;
    *dst.ptr=op==1 ? old+v : (op==2 ? std::min(old,v) : std::max(old,v));
    ++transfers;
    phase=3;
}
}

#include "atomic_dma.hpp"
static __gm__ int32_t bins[10];
static __gm__ float sums[3];
constexpr int N=4099;

int main() {
    for (int cores : {1,2,7,32}) {
        for (int i=0;i<10;++i) bins[i]=0;
        for (int i=0;i<3;++i) sums[i]=0;
        bins[0]=17; bins[9]=23; sums[0]=11.f; sums[2]=12.f;
        AscendC::transfers=0;
        std::vector<std::thread> workers;
        for (int id=cores-1;id>=0;--id) {
            for (int grid=0;grid<2;++grid) {
                workers.emplace_back([=] {
                    AscendC::block=id;
                    AscendC::cores=cores;
                    if (grid==0) partitioned_Scatter(bins,sums,N,5,4,2,8,4,4);
                    else partitioned_Scatter(bins,sums,N,65,1,1,64,1,1);
                    assert(!AscendC::op && !AscendC::phase);
                });
            }
        }
        for (auto& worker:workers) worker.join();
        assert(AscendC::transfers==N*12);
        serial_Finish(bins,1,1,1,1,1,1);
        assert(AscendC::transfers==N*12);
        int expected[]={17,2*((N+2)/3)+1,2*((N+1)/3),2*(N/3),-2*N,1-N,N-1,16*N+1,16*N,23};
        for(int i=0;i<10;++i) assert(bins[i]==expected[i]);
        assert(sums[0]==11.f && sums[1]==N*0.5f && sums[2]==12.f);
    }
}
