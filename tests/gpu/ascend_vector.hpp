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
struct bfloat16_t { uint16_t bits; };
constexpr int PIPE_ALL = 0;

namespace AscendC {
enum class TPosition { VECCALC };
inline thread_local int block, blocks;
inline thread_local uint64_t read_bytes;
inline thread_local uint64_t dma_calls;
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
    template<class T> View<T> Get() {
        assert(values.size()*4 % sizeof(T) == 0);
        return {reinterpret_cast<T*>(values.data()), int(values.size()*4/sizeof(T))};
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

enum class CMPMODE { GE, LT, LE, GT, EQ };
enum class SELMODE { VSEL_TENSOR_TENSOR_MODE };
inline void Compare(View<uint8_t> dst, View<float> a, View<float> b, CMPMODE mode, int n) {
    assert(n > 0 && n % 64 == 0 && dst.count >= n/8);
    for (int i = 0; i < n; i += 8) {
        uint8_t result = 0;
        for (int j = 0; j < 8; ++j) {
            float x = a.GetValue(i+j), y = b.GetValue(i+j);
            bool bit = mode == CMPMODE::LT ? x < y : mode == CMPMODE::GT ? x > y :
                       mode == CMPMODE::LE ? x <= y : mode == CMPMODE::GE ? x >= y : x == y;
            result |= int(bit) << j;
        }
        dst.SetValue(i/8, result);
    }
}
inline void Select(View<float> dst, View<uint8_t> mask, View<float> yes, View<float> no, SELMODE mode, int n) {
    assert(mode == SELMODE::VSEL_TENSOR_TENSOR_MODE);
    for (int j = 0; j < n; ++j)
        dst.SetValue(j, (mask.GetValue(j/8) >> (j%8)) & 1 ? yes.GetValue(j) : no.GetValue(j));
}
inline void Abs(View<float> dst, View<float> src, int n) {
    for (int j = 0; j < n; ++j) dst.SetValue(j, std::fabs(src.GetValue(j)));
}
inline void Compares(View<uint8_t> dst, View<float> src, float value, CMPMODE mode, int n) {
    assert(n > 0 && n % 64 == 0);
    for (int i = 0; i < n; i += 8) {
        uint8_t result = 0;
        for (int j = 0; j < 8; ++j) {
            float x = src.GetValue(i+j);
            if (mode == CMPMODE::GE ? x >= value : x < value) result |= 1 << j;
        }
        dst.SetValue(i/8, result);
    }
}

enum class RoundMode { CAST_NONE, CAST_RINT };
template<class D, class S> void Cast(View<D> dst, View<S> src, RoundMode mode, int n) {
    // Deliberately saturate and flush. Boundary repair in the emitted code
    // must be observable even on hosts that preserve IEEE subnormals.
    if constexpr (std::is_same_v<S,float>) {
        assert(mode == RoundMode::CAST_RINT);
        for (int j = 0; j < n; ++j) {
            float x = src.GetValue(j);
            if constexpr (std::is_same_v<D,half>) {
                if (std::fabs(x) < 0x1p-14f) x = 0;
                dst.SetValue(j, half(std::fmax(-65504.f, std::fmin(x, 65504.f))));
            } else {
                static_assert(std::is_same_v<D,bfloat16_t>);
                if (std::fabs(x) < 0x1p-126f) x = 0;
                x = std::fmax(-0x1.fep+127f, std::fmin(x, 0x1.fep+127f));
                uint32_t raw = __builtin_bit_cast(uint32_t,x);
                uint16_t top = uint16_t(raw >> 16), tail = uint16_t(raw);
                if (tail > 32768 || (tail == 32768 && (top & 1))) ++top;
                dst.SetValue(j, {top});
            }
        }
    } else {
        assert(mode == RoundMode::CAST_NONE);
        for (int j = 0; j < n; ++j) {
            if constexpr (std::is_same_v<S,bfloat16_t>) {
                uint32_t bits = uint32_t(src.GetValue(j).bits) << 16;
                float x = __builtin_bit_cast(float,bits);
                dst.SetValue(j, std::fabs(x) < 0x1p-126f ? 0.f : x);
            } else if constexpr (std::is_same_v<S,half>) {
                float x = float(src.GetValue(j));
                dst.SetValue(j, std::fabs(x) < 0x1p-14f ? 0.f : x);
            } else {
                static_assert(std::is_same_v<S,int8_t> && std::is_same_v<D,half>);
                dst.SetValue(j, D(src.GetValue(j)));
            }
        }
    }
}
template<class T> void DataCopyPad(View<T> dst, View<T> src, DataCopyExtParams p) {
    ++dma_calls;
    assert(p.count == 1 && !p.src && !p.dst && !p.reserved && p.bytes % sizeof(T) == 0);
    assert(p.bytes && p.bytes / sizeof(T) <= unsigned(dst.count) && p.bytes / sizeof(T) <= unsigned(src.count));
    std::memcpy(dst.ptr, src.ptr, p.bytes);
}
template<class T> void DataCopyPad(View<T> dst, View<T> src, DataCopyExtParams p, DataCopyPadExtParams<T> pad) {
    assert(!pad.pad);
    read_bytes += p.bytes;
    DataCopyPad(dst, src, p);
}

inline void Sub(View<float> dst, View<float> a, View<float> b, int count) {
    for (int j = 0; j < count; ++j) dst.SetValue(j, a.GetValue(j) - b.GetValue(j));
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
