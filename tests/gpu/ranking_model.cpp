// Execute emitted AIV lane loops with Clang preserving distinct GM pointers.
#include <algorithm>
#include <cassert>
#include <cmath>
#include <cstdint>
#include <numeric>
#include <vector>
#define __aicore__
#define __global__
#define __vector__
#define __gm__ __attribute__((address_space(1)))
enum class mem_dsb_t { DSB_DDR };
namespace AscendC {
enum class TPosition { VECCALC };
template<TPosition> struct TBuf {};
struct TPipe {
    template<class T> void InitBuffer(T&, int bytes) { assert(bytes == 64); }
};
}
#define csxx_aiv_expf(x, lane) std::exp(x)
void asc_init() {}
void asc_dcci_entire_out() {}
void asc_sync_data_barrier(mem_dsb_t) {}
#include "ranking.hpp"

constexpr int Capacity = 151936;
static __gm__ float input[Capacity], output[Capacity+1], grad[Capacity], delta[Capacity+1];
static __gm__ int32_t even[Capacity], odd[Capacity];
static __gm__ int64_t ids[Capacity+1];

static void check(const std::vector<int>& reference, int width, int n) {
    assert(ids[n] == -77 && output[n] == -77);
    for (int i = 0; i < n; ++i) {
        assert(ids[i] == reference[i]);
        float a = output[i], b = input[reference[i]];
        assert((std::isnan(a) && std::isnan(b)) || (a == b && std::signbit(a) == std::signbit(b)));
        grad[i] = float(i + 1);
    }
    for (int i = 0; i <= width; ++i) delta[i] = -2;
    serial_RankScatter(grad, ids, delta, n, width, n, 0, (n + 255)/256,1,1,256,1,1);
    for (int i = 0; i < width; ++i)
        assert(delta[reference[i]] == (i < n ? float(i+1) : -2));
    assert(delta[width] == -2);
}

static void routing(int depth, int experts) {
    constexpr int rows = 32;
    for (int i = 0; i < rows * depth; ++i) input[i] = 0;
    for (int i = 0; i < rows; ++i) {
        if (depth) input[i * depth + i] = 1;
        for (int j = 0; j < experts; ++j) {
            float v = 1000.f + ((j + i * 3) % experts) * 0.125f;
            if (depth) grad[i * experts + j] = v;
            else input[i * experts + j] = v;
        }
    }
    for (int k : {1, 3, 8}) {
        serial_Route(input, grad, output, ids, depth, experts, k, 0, rows,1,1,32,1,1);
        double denom = 0;
        for (int j = 0; j < k; ++j) denom += std::exp(-j * 0.125);
        for (int i = 0; i < rows; ++i)
            for (int j = 0; j < k; ++j) {
                int column = (experts * 5 - 1 - j - i * 3) % experts;
                assert(ids[i*k+j] == column);
                assert(std::abs(output[i*k+j] - std::exp(-j * 0.125)/denom) < 1e-6);
            }
    }
}

int main() {
    routing(0, 256);
    routing(64, 32);
    for (int width : {1, 3, 8, 9, 31, 32, 33, 63, 257, 1537, Capacity}) {
        for (int i = 0; i < width; ++i) {
            float x = float((i * 23) % 47 - 23);
            if (i % 17 == 2) x = -0.f;
            if (i % 59 == 6) x = 0.f;
            if (i % 97 == 1) x = INFINITY;
            if (i % 29 == 0) x = NAN;
            input[i] = x;
        }
        for (bool high : {true, false}) {
            std::vector<int> reference(width);
            std::iota(reference.begin(), reference.end(), 0);
            std::stable_sort(reference.begin(), reference.end(), [=](int i, int j) {
                float a = input[i], b = input[j];
                if (std::isnan(a) != std::isnan(b)) return high ? std::isnan(a) : std::isnan(b);
                return high ? a > b : a < b;
            });
            for (int k : {1, 7, 8, 9, 15, 17, 32}) {
                if (k > width) continue;
                ids[k] = -77;
                output[k] = -77;
                serial_RowTop(input, output, ids, width, k, 0, high, 0, 1,1,1,32,1,1);
                check(reference, width, k);
            }
            if (width <= 32) continue;
            auto a = even;
            auto b = odd;
            for (int run = 1; run < width; run *= 2) {
                serial_RankMerge(input, a, b, width, width, run, high, 0, (width+255)/256,1,1,256,1,1);
                std::swap(a,b);
            }
            ids[width] = -77;
            output[width] = -77;
            serial_RankPick(input, a, output, ids, width, width, width, 0, 0, (width+255)/256,1,1,256,1,1);
            check(reference, width, width);
        }
    }
}
