// Model staged DMA. Preserve Clang's distinction between GM and
// private pointers and count every actual store, including the last flush.
#include <unordered_set>
#include <unordered_map>
namespace AscendC {
enum class TPosition { VECCALC, VECOUT };
inline int atomic_mode = 0;
inline size_t atomic_writes = 0;
template<class T> void SetAtomicAdd() { assert(!atomic_mode); atomic_mode=1; }
template<class T> void SetAtomicMin() { assert(!atomic_mode); atomic_mode=2; }
template<class T> void SetAtomicMax() { assert(!atomic_mode); atomic_mode=3; }
inline void SetAtomicNone() { assert(atomic_mode); atomic_mode=0; }
inline int block, cores, bytes;
inline size_t loads, writes, load_bytes, write_bytes;
struct Traffic { size_t loads=0, writes=0, load_bytes=0, write_bytes=0; };
inline std::unordered_map<uintptr_t, Traffic> traffic;
template<class T> Traffic& transfers(__gm__ T* base) {
    return traffic[reinterpret_cast<uintptr_t>(base)];
}
inline std::unordered_set<uintptr_t> touched;
// Mutable spans can write the same address again, but only on the same core.
inline bool updates = false;
inline std::unordered_map<uintptr_t, int> writers;
inline int GetBlockIdx() { return block; }
inline int GetBlockNum() { return cores; }
template<int pipe> void PipeBarrier() { static_assert(pipe == 0); }

template<class T> struct GlobalTensor {
    __gm__ T* ptr = nullptr;
    __gm__ T* base = nullptr;
    int count = 0;
    void SetGlobalBuffer(__gm__ T* p, int n) { assert(p && n>0); base = ptr = p; count = n; }
    GlobalTensor operator[](int i) const {
        assert(i >= 0 && i < count);
        return {ptr+i, base, count-i};
    }
};
template<class T> struct LocalTensor {
    T* ptr = nullptr;
    int count = 0;
    LocalTensor operator[](int i) const {
        assert(i >= 0 && i < count);
        return {ptr+i, count-i};
    }
    T GetValue(int i) const { assert(i>=0 && i<count); return ptr[i]; }
    void SetValue(int i, T x) { assert(i>=0 && i<count); ptr[i]=x; }
};
template<TPosition> struct TBuf {
    std::vector<uint64_t> memory;
    template<class T> LocalTensor<T> Get() {
        return {reinterpret_cast<T*>(memory.data()), int(memory.size()*8/sizeof(T))};
    }
};
struct TPipe {
    TPipe() { bytes = 0; }
    template<class T> void InitBuffer(T& buf, int n) {
        bytes += n;
        assert(bytes <= 65536 && n>0 && n%32==0);
        buf.memory.resize(n/8);
    }
};
struct DataCopyExtParams { uint32_t count, bytes, src, dst, reserved; };
template<class T> struct DataCopyPadExtParams { bool pad; int left,right; T fill; };

template<class T> void DataCopyPad(LocalTensor<T> dst, GlobalTensor<T> src,
                                  DataCopyExtParams p, DataCopyPadExtParams<T> pad) {
    int count = p.bytes / sizeof(T);
    assert(!atomic_mode && !pad.pad && p.count==1 && p.bytes && p.bytes%sizeof(T)==0);
    assert(count<=src.count && count<=dst.count);
    ++loads;
    load_bytes += p.bytes;
    auto& record = transfers(src.base);
    ++record.loads;
    record.load_bytes += p.bytes;
    for (int j=0; j<count; ++j) dst.SetValue(j, src.ptr[j]);
}
template<class T> void DataCopyPad(GlobalTensor<T> dst, LocalTensor<T> src, DataCopyExtParams p) {
    int count = p.bytes / sizeof(T);
    assert(p.count==1 && p.bytes && p.bytes%sizeof(T)==0);
    assert(count<=src.count && count<=dst.count);
    ++writes;
    write_bytes += p.bytes;
    auto& record = transfers(dst.base);
    ++record.writes;
    record.write_bytes += p.bytes;
    if (atomic_mode) {
        assert(atomic_mode==1 && count==1 && p.bytes==4);
        // These mixed read/scatter cases use add and bounded values.
        // atomic_dma.cpp exercises concurrent writers and the other modes.
        dst.ptr[0] += src.GetValue(0);
        touched.insert(reinterpret_cast<uintptr_t>(dst.ptr));
        ++atomic_writes;
        return;
    }
    for (int j=0; j<count; ++j) {
        const auto address = reinterpret_cast<uintptr_t>(dst.ptr+j);
        bool first = touched.insert(address).second;
        if (updates) assert(writers.emplace(address, block).first->second == block);
        else assert(first);
        dst.ptr[j]=src.GetValue(j);
    }
}
}
constexpr int PIPE_ALL = 0;

template<class F, class... Args>
void distributed(int cores, size_t stores, F f, Args... args) {
    AscendC::touched.clear();
    AscendC::writers.clear();
    AscendC::traffic.clear();
    AscendC::loads = AscendC::writes = 0;
    AscendC::atomic_writes = 0;
    AscendC::load_bytes = AscendC::write_bytes = 0;
    AscendC::cores = cores;
    // Reverse order catches hidden dependencies on lower numbered cores.
    for (AscendC::block = cores - 1; AscendC::block >= 0; --AscendC::block) f(args...);
    assert(!AscendC::atomic_mode && AscendC::touched.size() == stores);
}
