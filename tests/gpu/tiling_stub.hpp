// Test the host probe's argument order, target setup and all 512 tails.
// Byte counts are artificial and intentionally non-monotone.
#pragma once
#include <cassert>
#include <cstdint>
#include <cstring>
#include <vector>
namespace ge {
struct Shape {
    int64_t count;
    explicit Shape(const std::vector<int64_t>& dims) : count(dims.at(0)) { assert(dims.size() == 1); }
};
}
namespace platform_ascendc {
inline bool ready;
struct PlatformAscendCManager {
    static PlatformAscendCManager* GetInstance(const char* soc) {
        static PlatformAscendCManager instance;
        ready = std::strcmp(soc, "Ascend910B1") == 0;
        return ready ? &instance : nullptr;
    }
};
}
namespace AscendC {
inline int length(const ge::Shape& shape, uint32_t size, bool reuse) {
    assert(platform_ascendc::ready && !reuse && size == 4);
    assert(shape.count > 0 && shape.count <= 512);
    return int(shape.count);
}
#define STUB(op, minimum, maximum) \
    inline void Get##op##MaxMinTmpSize(const ge::Shape& s, uint32_t size, bool reuse, \
                                        uint32_t& hi, uint32_t& lo) { \
        const int n = length(s, size, reuse); (void)n; \
        lo = minimum; hi = maximum; \
    }
STUB(Erf, 513, n == 511 ? 66000 : n == 253 ? 12001 : 2048)
STUB(Erfc, 33, 512)
STUB(Tanh, 9000, 90000)
STUB(Sin, 17, n == 1 ? 113 : 256)
STUB(Cos, 33, n == 1 ? 293 : 512)
#undef STUB
}
