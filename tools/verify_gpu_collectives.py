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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--clang", default="clang++")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-votes-") as temp:
        for backend in ("nvidia", "ascend"):
            model(args.compiler, args.clang, Path(temp), backend)


if __name__ == "__main__":
    main()
