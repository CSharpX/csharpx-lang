// Test-only C++ model of the subset used by the emitted row kernels.
// Check buffer extents and work distribution. No pipeline timing or SDK ABI.
#include <cassert>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <type_traits>
#include <vector>

#define __global__
#define __vector__
#define __gm__
constexpr int PIPE_ALL = 0;

namespace AscendC {
enum class TPosition { VECCALC };
inline thread_local int block, blocks;
inline thread_local uint64_t read_bytes;
inline int GetBlockIdx() { return block; }
inline int GetBlockNum() { return blocks; }
template<int pipe> void PipeBarrier() { static_assert(pipe == PIPE_ALL); }

template<class T> struct View {
    T* ptr = nullptr;
    int count = 0;
    void SetGlobalBuffer(T* p, int n) { ptr = p; count = n; }
    View operator[](int offset) const {
        assert(offset >= 0 && offset < count);
        return {ptr + offset, count - offset};
    }
    T GetValue(int i) const { assert(i >= 0 && i < count); return ptr[i]; }
    void SetValue(int i, T value) const { assert(i >= 0 && i < count); ptr[i] = value; }
};
template<class T> using GlobalTensor = View<T>;
template<TPosition> struct TBuf {
    std::vector<float> values;
    int64_t indices[4] = {};
    template<class T> View<T> Get() {
        if constexpr (std::is_same_v<T, int64_t>) {
            assert(values.size() == 8);
            return {indices, 4};
        } else {
            static_assert(std::is_same_v<T, float>);
            return {values.data(), int(values.size())};
        }
    }
};
struct TPipe {
    template<TPosition P> void InitBuffer(TBuf<P>& tmp, int bytes) {
        assert(bytes > 0 && bytes <= 65536 && bytes % 32 == 0);
        tmp.values.resize(bytes / 4, NAN);
    }
};
struct DataCopyExtParams { uint32_t count, bytes, src, dst, reserved; };
template<class T> struct DataCopyPadExtParams { bool pad; int left, right; T value; };

inline void Sub(View<float> dst, View<float> a, View<float> b, int count) {
    for (int j = 0; j < count; ++j) dst.SetValue(j, a.GetValue(j) - b.GetValue(j));
}
inline void DataCopyPad(View<int64_t> dst, View<int64_t> src, DataCopyExtParams p) {
    assert(p.count == 1 && !p.src && !p.dst && !p.reserved && p.bytes == 8);
    dst.SetValue(0, src.GetValue(0));
}
inline void DataCopyPad(View<float> dst, View<float> src, DataCopyExtParams p) {
    assert(p.count == 1 && !p.src && !p.dst && !p.reserved && p.bytes % 4 == 0);
    assert(p.bytes > 0 && p.bytes / 4 <= unsigned(dst.count) && p.bytes / 4 <= unsigned(src.count));
    std::memcpy(dst.ptr, src.ptr, p.bytes);
}
inline void DataCopyPad(View<float> dst, View<float> src, DataCopyExtParams p, DataCopyPadExtParams<float> pad) {
    assert(!pad.pad);
    read_bytes += p.bytes;
    DataCopyPad(dst, src, p);
}
template<class T> void ReduceMax(View<T> dst, View<T> src, View<T> scratch, int n, bool index) {
    assert(!index && n > 0 && scratch.count >= n);
    T max = src.GetValue(0);
    for (int j = 1; j < n; ++j) max = std::fmax(max, src.GetValue(j));
    dst.SetValue(0, max);
}
template<class T> void ReduceSum(View<T> dst, View<T> src, View<T> scratch, int n) {
    assert(n > 0 && scratch.count >= n);
    T sum = 0;
    for (int j = 0; j < n; ++j) sum += src.GetValue(j);
    dst.SetValue(0, sum);
}
inline void Adds(View<float> dst, View<float> src, float value, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, src.GetValue(j) + value);
}
template<class T> void Duplicate(View<T> dst, T value, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, value);
}
inline void Mul(View<float> dst, View<float> a, View<float> b, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, a.GetValue(j) * b.GetValue(j));
}
inline void Div(View<float> dst, View<float> a, View<float> b, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, a.GetValue(j) / b.GetValue(j));
}
inline void Add(View<float> dst, View<float> a, View<float> b, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, a.GetValue(j) + b.GetValue(j));
}
inline void Muls(View<float> dst, View<float> src, float value, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, src.GetValue(j) * value);
}
inline void Exp(View<float> dst, View<float> src, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, std::exp(src.GetValue(j)));
}
inline void Ln(View<float> dst, View<float> src, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, std::log(src.GetValue(j)));
}
inline void Sqrt(View<float> dst, View<float> src, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, std::sqrt(src.GetValue(j)));
}
} // namespace AscendC
