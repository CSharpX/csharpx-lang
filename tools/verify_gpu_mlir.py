"""Lower CSharpX tile MLIR with a local LLVM/MLIR installation and execute it."""
import argparse
import ctypes
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PASSES = (
    "--canonicalize", "--cse", "--convert-scf-to-cf", "--convert-math-to-llvm",
    "--convert-arith-to-llvm", "--convert-index-to-llvm", "--finalize-memref-to-llvm",
    "--convert-cf-to-llvm", "--convert-func-to-llvm", "--reconcile-unrealized-casts",
)


def compile_ir(args, temp, project):
    def tool(name):
        return args.llvm_bin / name if args.llvm_bin else name

    module = subprocess.check_output([
        args.compiler, "gpu", "mlir", ROOT / "examples" / project, "--backend", "nvidia",
    ])
    llvm = subprocess.check_output([tool("mlir-opt"), *PASSES], input=module)
    ir = subprocess.check_output([tool("mlir-translate"), "--mlir-to-llvmir"], input=llvm)
    library = temp / (project + ".so")
    subprocess.run([tool("clang"), "-shared", "-fPIC", "-O2", "-x", "ir", "-",
                    "-lm", "-o", library], input=ir, check=True)
    return ctypes.CDLL(str(library))


def verify(kernel):
    # MLIR's unranked arguments are not used here. Each ranked 1D memref
    # expands to allocated, aligned, offset, size and stride in the LLVM ABI.
    f32 = ctypes.c_float
    pointer = ctypes.POINTER(f32)
    index = ctypes.c_int64
    kernel.argtypes = [pointer, pointer, index, index, index] * 3 + [f32, ctypes.c_int32]
    kernel.restype = None
    for n in (0, 1, 63, 64, 65, 1023, 1024, 1025, 2051, 16391):
        storage = f32 * (n + 17)
        left = storage(*(i % 31 - 16 for i in range(n + 17)))
        bias = storage(*(i % 7 for i in range(n + 17)))
        out = storage(*([-123.0] * (n + 17)))
        memrefs = [arg for buf in (left, bias, out) for arg in (buf, buf, 0, n, 1)]
        kernel(*memrefs, 2.0, n)
        for i, value in enumerate(out):
            expected = max(0, 2 * left[i] + bias[i]) if i < n else -123.0
            if value != expected:
                raise SystemExit(f"n={n}, index={i}: expected {expected}, got {value}")
    print("MLIR AffineRelu passed 10 lengths including all guard elements.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--llvm-bin", type=Path, help="Directory with mlir-opt, mlir-translate and clang")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-mlir-") as temp:
        verify(compile_ir(args, Path(temp), "GpuTile").AffineRelu)


if __name__ == "__main__":
    main()
