#include "ascend_vector.hpp"
#include "tile_select.hpp"

int main() {
    const float samples[] = {NAN, -INFINITY, -2, -1, -0.f, 0, 1, 2, 3, INFINITY};
    const float expected[] = {101, -9, -5, -1, -0.f, 0, 1, 5, 9, 9};
    for (int n : {1, 7, 8, 31, 63, 64, 65, 255, 509, 1023, 1024, 1025, 7169, 17473}) {
        for (bool inplace : {false, true}) {
            std::vector<float> input(n+1, -99), output(n+1, 97);
            for (int j = 0; j < n; ++j) input[j] = samples[j % 10];
            auto dst = inplace ? input.data() : output.data();
            AscendC::read_bytes = 0;
            AscendC::blocks = 7;
            for (AscendC::block = 0; AscendC::block < AscendC::blocks; ++AscendC::block)
                gpu_Branch(input.data(), dst, -2.f, 2.f, n);
            assert(AscendC::read_bytes == uint64_t(n)*4);
            assert(input[n] == -99 && output[n] == 97);
            for (int j = 0; j < n; ++j) {
                float value = expected[j % 10];
                assert(dst[j] == value && std::signbit(dst[j]) == std::signbit(value));
            }
        }
    }
}
