"""Execute emitted row kernel bodies against CPU models of SIMT and Ascend C.

This deliberately bypasses the vendor headers, launch syntax and driver ABI.
It can detect faulty indexing, missed chunks and reductions in generated code.
Use the vendor toolchain and on-device tests for actual device validation.
"""
import argparse
import ctypes
from pathlib import Path
import subprocess
import tempfile

from verify_gpu_mlir import ROOT, verify_rows

SIMT = """
#include <cassert>
#include <math.h>
#include "runtime/gpu/cpu.hpp"
#define __global__
#define __shared__ static
#define __ubuf__ static
#define asc_syncthreads __syncthreads
"""
VECTOR = '#include "tests/gpu/ascend_vector.hpp"\n'


def model(compiler, clang, temp, backend):
    text = subprocess.check_output([
        compiler, "gpu", "emit", ROOT / "examples" / "TorchMatmul", "--backend", backend,
    ], text=True)
    vector = backend == "ascend-a2"
    parts = [VECTOR if vector else SIMT]
    for name in ("RowSum", "RowMean", "RowSoftmax", "RowLogSoftmax"):
        prefix = "__global__ __vector__" if vector else "__global__"
        start = text.index(f"{prefix} void gpu_{name}(")
        end = text.index("\n}\n", start) + 3
        parts.append(text[start:end])
        parts.append(f'extern "C" void {name}(float* x, float* y, int rows, int cols) {{')
        if vector:
            parts.append("  AscendC::read_bytes = 0;")
            parts.append("  AscendC::blocks = rows < 8 ? rows : 8;")
            parts.append("  for (AscendC::block=0; AscendC::block<AscendC::blocks; ++AscendC::block)")
            parts.append(f"    gpu_{name}(x, y, rows, cols);")
            scans = "(cols <= 1024 ? 1 : 3)" if "Softmax" in name else "1"
            parts.append(f"  assert(AscendC::read_bytes == uint64_t(rows) * cols * 4 * {scans});")
        else:
            # Force one block to process multiple rows and reuse shared memory.
            parts.append("  int status = gpu_launch(dim3(1), dim3(256), true, [=] {")
            parts.append(f"    gpu_{name}(x, y, rows, cols);")
            parts.append("  }); assert(status == 0);")
        parts.append("}")
    source = temp / f"{backend}.cpp"
    source.write_text("\n".join(parts), encoding="utf-8")
    output = source.with_suffix(".so")
    subprocess.run([clang, "-std=c++17", "-O2", "-pthread", "-shared", "-fPIC", "-I", ROOT,
                    source, "-o", output], check=True)
    return ctypes.CDLL(str(output))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--clang", default="clang++")
    parser.add_argument("--backend", choices=("nvidia", "ascend", "ascend-a2"), action="append")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-rows-") as tmp:
        for backend in args.backend or ["ascend-a2", "nvidia", "ascend"]:
            print(f"CPU model of {backend}", flush=True)
            verify_rows(model(args.compiler.resolve(), args.clang, Path(tmp), backend), mlir=False)


if __name__ == "__main__":
    main()
