#include "ascend_vector.hpp"
#include "tile_real.hpp"
#include <cstdio>
#include <cstring>
#include <random>

uint32_t bits(float x) {
    uint32_t b;
    std::memcpy(&b,&x,sizeof b);
    return b;
}
bool close(float ref, float got) {
    if (std::isnan(ref) && std::isnan(got)) return true;
    if (bits(ref) == bits(got)) return true;
    if (ref == 0 || got == 0 || !std::isfinite(ref) || !std::isfinite(got)) return false;
    return std::signbit(ref) == std::signbit(got) &&
           std::abs(int64_t(bits(ref))-int64_t(bits(got))) <= 5;
}
int main() {
    const float samples[] = {NAN,-INFINITY,INFINITY,-0.f,0.f,1.f,-1.f,0.0000001f,-0.0000001f,
        0.99999994f,1.0000001f,-0.99999994f,-1.0000001f,-0.125f,0.125f,0.41421356f,-0.41421356f,
        0x1.f02bc8p-4f,-0x1.efdf3cp-4f,0x1.f53826p-5f,
        -4096.f,4096.f,1.e-34f,-1.e-34f,1.e35f,-1.e35f,88.f,-88.f,89.f,-89.f,89.41598f,
        127.99999f,128.f,-150.f,-149.99998f,-149.f,1.e-45f,-1.e-45f};
    std::vector<float> a,b;
    for (float x : samples) for (float y : samples) {
        a.push_back(x);
        b.push_back(y);
    }
    std::mt19937 rng(912);
    for (int i = 0; i < 21001; ++i) {
        auto sample = [&] { return float(int(rng()%4000001)-2000000)*(i%2 ? 0.0001f : 0.0000005f); };
        a.push_back(sample());
        b.push_back(sample());
    }
    const int n = int(a.size());
    for (int op=0; op<14; ++op) {
        for (bool inplace : {false,true}) {
            std::vector<float> x=a, z(n+1, -97.f);
            x.push_back(99.f);
            float* src = x.data();
            float* out = inplace ? src : z.data();
            AscendC::read_bytes = 0;
            AscendC::blocks = 7;
            for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block) {
                switch (op) {
                case 0: gpu_TestAsin(src,out,n); break;
                case 1: gpu_TestAcos(src,out,n); break;
                case 2: gpu_TestAtan(src,out,n); break;
                case 3: gpu_TestAsinh(src,out,n); break;
                case 4: gpu_TestAcosh(src,out,n); break;
                case 5: gpu_TestAtanh(src,out,n); break;
                case 6: gpu_TestSinh(src,out,n); break;
                case 7: gpu_TestCosh(src,out,n); break;
                case 8: gpu_TestTan(src,out,n); break;
                case 9: gpu_TestExp2(src,out,n); break;
                case 10: gpu_TestLog2(src,out,n); break;
                case 11: gpu_TestLog10(src,out,n); break;
                case 12: gpu_TestRsqrt(src,out,n); break;
                case 13: gpu_TestAtan2(src,b.data(),out,n); break;
                }
            }
            assert(AscendC::read_bytes == uint64_t(n)*(op==13 ? 8 : 4));
            assert(x[n] == 99.f && z[n] == -97.f);
            for (int i=0; i<n; ++i) {
                const float t = a[i];
                float ref=0;
                switch (op) {
                case 0: ref=std::asin(t); break;
                case 1: ref=std::acos(t); break;
                case 2: ref=std::atan(t); break;
                case 3: ref=std::asinh(t); break;
                case 4: ref=std::acosh(t); break;
                case 5: ref=std::atanh(t); break;
                case 6: ref=std::sinh(t); break;
                case 7: ref=std::cosh(t); break;
                case 8: ref=std::tan(t); break;
                case 9: ref=std::exp2(t); break;
                case 10: ref=std::log2(t); break;
                case 11: ref=std::log10(t); break;
                case 12: ref=1.f/std::sqrt(t); break;
                case 13: ref=std::atan2(t,b[i]); break;
                }
                if (!close(ref,out[i])) {
                    std::fprintf(stderr, "op %d i %d t=%a b=%a ref=%a got=%a\n",op,i,t,b[i],ref,out[i]);
                    return 1;
                }
            }
        }
    }
}
