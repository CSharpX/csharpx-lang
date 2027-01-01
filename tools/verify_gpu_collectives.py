"""Exercise generated SIMT collective bodies on the CPU without a vendor SDK.

The shim checks lane indexing and synchronization. It cannot check device
address spaces, memory ordering on actual hardware, launch syntax or the ABI.
"""
import argparse
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]

PRELUDE = """
#include <cmath>
#include "runtime/gpu/cpu.hpp"
#define __global__
#define __device__
#define __aicore__
#define __ubuf__
#define asc_syncthreads __syncthreads
#define asc_atomic_add atomicAdd
#define asc_activemask __activemask
#define asc_ballot(predicate) __ballot_sync(0xffffffffu, (predicate))
#define asc_shfl(value, src, width) __shfl_sync(0xffffffffu, (value), (src), (width))
"""


def model(compiler, clang, root, backend):
    text = subprocess.check_output([
        compiler, "gpu", "emit", ROOT / "examples/GpuCollectives", "--backend", backend
    ], text=True)
    body = "\n".join(line for line in text.splitlines() if not line.startswith("#include"))
    # Device address space declarations become one static array per block,
    # while address space qualifiers on helper arguments disappear.
    body = body.replace("__ubuf__ int32_t csxx_votes[1];", "static int32_t csxx_votes[1];")
    parts = [PRELUDE]
    kernels = []
    while 'extern "C" int gpu_launch_' in body:
        device, launcher = body.split('extern "C" int gpu_launch_', 1)
        parts.append(device)
        kernels.append(launcher.split("(", 1)[0])
        body = launcher.split("\n}\n", 1)[1]
    if not kernels:
        raise RuntimeError("Expected collective kernels")
    parts.append("int main() {")
    for kernel in kernels:
        parts.append(f"""
    {{
        int32_t output[130] = {{}};
        int status = gpu_launch(dim3(2), dim3(8,4,2), true, [&] {{ gpu_{kernel}(output + 1); }});
        if (status || output[0] || output[129]) return 1;
        for (int i = 1; i <= 128; ++i) if (output[i] != 1) return 2;
    }}
""")
    parts.append("}")
    src = root / f"{backend}.cpp"
    src.write_text("\n".join(parts), encoding="utf-8")
    exe = root / backend
    subprocess.run([clang, "-std=c++17", "-O2", "-pthread", "-I", ROOT, src, "-o", exe], check=True)
    subprocess.run([exe], check=True, timeout=30)
    print(f"{backend} CPU model: {', '.join(kernels)}, 128 lanes and both guards passed")


def sampling_model(compiler, clang, root, backend):
    text = subprocess.check_output([
        compiler, "gpu", "emit", ROOT / "libraries/TorchSharp/Kernels.csxx", "--backend", backend
    ], text=True)
    pieces = [PRELUDE, "#include <algorithm>\n#include <numeric>\n#include <cassert>"]
    if backend == "ascend":
        first = text.index("__aicore__ inline int32_t csxx_warp_source(")
        pieces.append(text[first:text.index("__aicore__ inline uint32_t csxx_warp_ballot(", first)])
    # The helper has a prototype and a definition. Preserve native shuffles
    # and the backend-specific lane calculation when extracting the latter.
    first = text.rindex("inline bool gpu_Earlier(")
    pieces.append(text[first:text.index("\n}\n", first)+3])
    for kernel in ("SampleTopP", "SampleOrdered", "VerifyDraft"):
        first = text.index(f"__global__ void gpu_{kernel}(")
        pieces.append(text[first:text.index("\n}\n", first)+3])
    pieces.append(r"""
int main() {
    for (int n : {7,33,255,256,257,4097}) {
        std::vector<float> logits(2*n), cdf(2*n+1,-1);
        std::vector<int32_t> order(2*n);
        for (int j=0; j<n; ++j) logits[n+j] = float((j*31)%53-26)/8;
        std::iota(order.begin()+n, order.end(), 0);
        std::stable_sort(order.begin()+n, order.end(),
            [&](int i,int j) {return logits[n+i] > logits[n+j];});
        float draws[] = {0,.993f};
        int64_t ids[] = {-1,-1,-1}, draft[] = {0,order[n]};
        float prob[] = {-1,-1,-1};
        uint8_t accept[] = {9,9,9};
        assert(!gpu_launch(dim3(1), dim3(32), true, [&] {
            if (n <= 256) gpu_SampleTopP(logits.data(),draws,ids,n,.75f,1,1);
            else gpu_SampleOrdered(logits.data(),order.data(),cdf.data(),draws,ids,n,.75f,1,1);
        }));
        std::vector<double> prefix;
        double mass=0, denom=0;
        for (int j=n; j<2*n; ++j) {
            double value = logits[n+order[j]] - logits[n+order[n]];
            mass += std::exp(value/.75);
            denom += std::exp(value);
            prefix.push_back(mass);
        }
        auto pos=std::upper_bound(prefix.begin(),prefix.end(),mass*draws[1])-prefix.begin();
        assert(ids[0]==-1 && ids[2]==-1 && ids[1]==order[n+pos]);
        assert(cdf[n-1]==-1 && cdf[2*n]==-1);
        assert(!gpu_launch(dim3(1), dim3(32), true, [&] {
            gpu_VerifyDraft(logits.data(),draft,ids,prob,accept,n,0,true,1);
        }));
        assert(ids[0]==-1 && ids[2]==-1 && ids[1]==order[n]);
        assert(accept[0]==9 && accept[1]==1 && accept[2]==9);
        assert(prob[0]==-1 && prob[2]==-1 && std::abs(prob[1] - 1/denom) < 1e-6);
    }
}
""")
    src = root / f"sampling-{backend}.cpp"
    src.write_text("\n".join(pieces), encoding="utf-8")
    exe = root / f"sampling-{backend}"
    subprocess.run([clang, "-std=c++17", "-O2", "-pthread", "-I", ROOT, src, "-o", exe], check=True)
    subprocess.run([exe], check=True, timeout=120)
    print(f"{backend} CPU model: nucleus sampling and draft verification, 6 widths and guards passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--clang", default="clang++")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-votes-") as temp:
        for backend in ("nvidia", "ascend"):
            model(args.compiler, args.clang, Path(temp), backend)
            sampling_model(args.compiler, args.clang, Path(temp), backend)


if __name__ == "__main__":
    main()
