#include "ascend_vector.hpp"
#include "tile_uniform.hpp"

static void same(float got, float expected) {
    if (std::isnan(expected)) { assert(std::isnan(got)); return; }
    assert(got == expected && std::signbit(got) == std::signbit(expected));
}

int main() {
    const float edge[] = {-0.f, 0.f, -3.f, 7.f, NAN, INFINITY, -INFINITY, -1.f};
    for (int n : {1, 7, 63, 64, 65, 1023, 1024, 1025, 17473}) {
        for (bool first : {false, true}) for (bool clamp : {false, true}) {
            std::vector<float> x(n+1, 77), y(n+1, 79), out(n+1, 83), other(n+1, 89);
            for (int j=0; j<n; ++j) {
                x[j]=edge[j%8];
                y[j]=edge[(j+3)%8];
            }
            AscendC::blocks=7;
            AscendC::read_bytes=0;
            for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block) {
                gpu_Choose(x.data(), y.data(), out.data(), first, n);
                // Write the first result in place. The second still needs the
                // original input, even when the first choice is nested.
                gpu_Mixed(x.data(), y.data(), x.data(), other.data(), first, clamp, n);
            }
            assert(AscendC::read_bytes==uint64_t(n)*16);
            assert(x[n]==77 && y[n]==79 && out[n]==83 && other[n]==89);
            for (int j=0; j<n; ++j) {
                const float a=edge[j%8], b=edge[(j+3)%8];
                const float selected=first ? a : b;
                same(out[j], selected);
                same(x[j], clamp && selected<0 ? 0.f : selected);
                same(other[j], first ? b+1.f : a-1.f);
            }
        }
    }
}
