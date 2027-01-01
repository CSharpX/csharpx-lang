// Compile on an Ascend C development host, then pass the JSON result to
// csxx gpu ... --backend ascend-a2 --ascend-math-profile path. No kernel or
// device allocation is needed. Query actual tail sizes, not just powers of 2.
#include "tiling/platform/platform_ascendc.h"
#include "tiling/tiling_api.h"
#include <cstdint>
#include <iostream>
#include <sstream>
#include <string>
#include <vector>

static bool token(const std::string& text) {
    return !text.empty() && text.size() <= 64 &&
           text.find_first_not_of("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._-+")
               == std::string::npos;
}

template<class Query>
static bool table(std::ostream& out, const char* name, Query query) {
    out << '"' << name << "\":[";
    for (int64_t n = 1; n <= 512; ++n) {
        std::vector<int64_t> dims{n};
        ge::Shape shape(dims);
        uint32_t max_bytes = 0, min_bytes = UINT32_MAX;
        query(shape, sizeof(float), false, max_bytes, min_bytes);
        if (max_bytes == 0 || min_bytes > max_bytes || max_bytes > UINT32_MAX - 31) {
            std::cerr << name << " length " << n << " invalid min/max: "
                      << min_bytes << "/" << max_bytes << '\n';
            return false;
        }
        if (n != 1) out << ',';
        out << '[' << min_bytes << ',' << max_bytes << ']';
    }
    out << ']';
    return true;
}

int main(int argc, char** argv) {
    if (argc != 3 || !token(argv[1]) || !token(argv[2])) {
        std::cerr << "Usage: probe_ascend_math SOC CANN_VERSION\n";
        return 2;
    }
    const std::string soc = argv[1];
    if (soc.rfind("Ascend910B", 0) != 0 && soc.rfind("Ascend910_93", 0) != 0) {
        std::cerr << "Expected an Atlas A2/A3 SoC for dav-2201.\n";
        return 2;
    }
    if (!platform_ascendc::PlatformAscendCManager::GetInstance(argv[1])) {
        std::cerr << "Could not initialize CANN for " << soc << '\n';
        return 1;
    }
    std::ostringstream out;
    out << R"({"schema":1,"arch":"dav-2201","dtype":"f32","reuse_source":false,)"
        << R"("soc":")" << soc << R"(","cann":")" << argv[2] << R"(","ops":{)";
    // Resolve the overload without a SinConfig/CosConfig, matching the
    // unconfigured AscendC::Sin/Cos overload emitted by the device backend.
#define QUERY(op) \
    if (!table(out, #op, [](const ge::Shape& shape, uint32_t size, bool reuse, \
                            uint32_t& hi, uint32_t& lo) { \
        AscendC::Get##op##MaxMinTmpSize(shape, size, reuse, hi, lo); \
    })) return 1
    QUERY(Erf);
    out << ',';
    QUERY(Erfc);
    out << ',';
    QUERY(Tanh);
    out << ',';
    QUERY(Sin);
    out << ',';
    QUERY(Cos);
#undef QUERY
    out << "}}\n";
    std::cout << out.str();
    return std::cout.good() ? 0 : 1;
}
