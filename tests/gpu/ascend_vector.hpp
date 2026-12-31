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
using half = _Float16;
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
        } else if constexpr (std::is_same_v<T, uint8_t> || std::is_same_v<T, int8_t> ||
                             std::is_same_v<T, half> || std::is_same_v<T, uint32_t> ||
                             std::is_same_v<T, int32_t>) {
            return {reinterpret_cast<T*>(values.data()), int(values.size()*4/sizeof(T))};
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

inline void Gather(View<float> dst, View<float> src, View<uint32_t> offset, uint32_t base, uint32_t n) {
    for (uint32_t j = 0; j < n; ++j) {
        uint64_t address = uint64_t(offset.GetValue(j)) + base;
        assert(address % 4 == 0 && address / 4 < uint32_t(src.count));
        dst.SetValue(j, src.GetValue(int(address / 4)));
    }
}

enum class RoundMode { CAST_NONE };
template<class D, class S> void Cast(View<D> dst, View<S> src, RoundMode mode, int n) {
    static_assert((std::is_same_v<S,int8_t> && std::is_same_v<D,half>) ||
                  (std::is_same_v<S,half> && std::is_same_v<D,float>));
    assert(mode == RoundMode::CAST_NONE);
    for (int j = 0; j < n; ++j) dst.SetValue(j, D(src.GetValue(j)));
}
inline void DataCopyPad(View<int32_t> dst, View<int32_t> src, DataCopyExtParams p, DataCopyPadExtParams<int32_t> pad) {
    assert(!pad.pad && p.count == 1 && p.bytes == 4 && !p.src && !p.dst && !p.reserved);
    read_bytes += 4;
    dst.SetValue(0, src.GetValue(0));
}
inline void DataCopyPad(View<int8_t> dst, View<int8_t> src, DataCopyExtParams p) {
    assert(p.count == 1 && !p.src && !p.dst && !p.reserved);
    assert(p.bytes && p.bytes <= unsigned(dst.count) && p.bytes <= unsigned(src.count));
    std::memcpy(dst.ptr,src.ptr,p.bytes);
}
inline void DataCopyPad(View<int8_t> dst, View<int8_t> src, DataCopyExtParams p, DataCopyPadExtParams<int8_t> pad) {
    assert(!pad.pad);
    read_bytes += p.bytes;
    DataCopyPad(dst,src,p);
}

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
template<class Unary> void Advanced(View<float> dst, View<float> src, View<uint8_t> temp, int n, Unary op) {
    assert(n > 0 && n <= 512 && temp.count == 32768 && dst.ptr != src.ptr);
    assert(reinterpret_cast<void*>(temp.ptr) != src.ptr && reinterpret_cast<void*>(temp.ptr) != dst.ptr);
    for (int j = 0; j < n; ++j) dst.SetValue(j, op(src.GetValue(j)));
}
inline void Erf(View<float> dst, View<float> src, View<uint8_t> temp, int n) {
    Advanced(dst, src, temp, n, [](float x) { return std::erf(x); });
}
inline void Erfc(View<float> dst, View<float> src, View<uint8_t> temp, int n) {
    Advanced(dst, src, temp, n, [](float x) { return std::erfc(x); });
}
inline void Tanh(View<float> dst, View<float> src, View<uint8_t> temp, int n) {
    Advanced(dst, src, temp, n, [](float x) { return std::tanh(x); });
}
inline void Sin(View<float> dst, View<float> src, View<uint8_t> temp, int n) {
    Advanced(dst, src, temp, n, [](float x) { return std::sin(x); });
}
inline void Cos(View<float> dst, View<float> src, View<uint8_t> temp, int n) {
    Advanced(dst, src, temp, n, [](float x) { return std::cos(x); });
}
inline void Relu(View<float> dst, View<float> src, int n) {
    for (int j = 0; j < n; ++j) {
        float x = src.GetValue(j);
        dst.SetValue(j, x < 0 ? 0 : x);
    }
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
