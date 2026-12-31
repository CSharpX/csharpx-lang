"""Lower CSharpX tile MLIR with a local LLVM/MLIR installation and execute it."""
import argparse
import ctypes
import math
import struct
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


def verify_rows(library, mlir=True):
    f32 = ctypes.c_float
    index = ctypes.c_int64
    pointer = ctypes.POINTER(f32)
    memref = [pointer, pointer, index, index, index]
    sizes = (1, 7, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 257, 1023, 1024, 1025, 2051)
    for name in ("RowSum", "RowMean", "RowSoftmax", "RowLogSoftmax"):
        kernel = getattr(library, name)
        kernel.restype = None
        kernel.argtypes = (memref * 2 if mlir else [pointer, pointer]) + [ctypes.c_int32] * 2
        for width in sizes:
            rows = 9
            n = rows * width
            x = (f32 * n)()
            expected = []
            for i in range(rows):
                base = (i - 4) * 500
                row = [base + (j % 13) - 6 for j in range(width)]
                row[-1 if i % 2 else 0] += 10
                if "Softmax" in name and width > 1024:
                    if i == 1:
                        row[:1024] = [-math.inf] * 1024
                    if i == 2:
                        row[1024:] = [-math.inf] * (width - 1024)
                    if i == 3:
                        row[1024] = base + 20
                    if i == 4:
                        row = [-math.inf] * width
                    if i == 5:
                        row[-1] = math.inf
                    if i == 6:
                        row[0] = math.nan
                x[i * width:(i + 1) * width] = row
                if name == "RowSum":
                    expected.append(sum(row))
                elif name == "RowMean":
                    expected.append(sum(row) / width)
                else:
                    peak = max(row)
                    weights = [math.exp(v - peak) for v in row]
                    total = sum(weights)
                    if name == "RowSoftmax":
                        expected.extend(w / total for w in weights)
                    else:
                        expected.extend((v - peak) - math.log(total) for v in row)
            count = len(expected)
            guard = [-271.0] * 17
            y = (f32 * (count + len(guard)))(*([-999.0] * count + guard))
            if mlir:
                kernel(x, x, 0, n, 1, y, y, 0, count, 1, rows, width)
            else:
                kernel(x, y, rows, width)
            for i, value in enumerate(expected):
                if math.isnan(y[i]) and math.isnan(value):
                    continue
                if not math.isclose(y[i], value, rel_tol=3e-6, abs_tol=2e-5):
                    raise SystemExit(f"{name}[{i}] width {width} expected {value}, got {y[i]}")
            if list(y[count:]) != guard:
                raise SystemExit(f"{name} overwrote a guard at width {width}")
    print(f"Four row operations passed {len(sizes)} widths with shifted logits and row guards.")


def matrix_bits(value, dtype):
    if dtype == "f32":
        return value
    if dtype == "f16":
        return int.from_bytes(struct.pack("<e", value), "little")
    # All test values are finite. BF16 takes the high 16 bits of FP32,
    # rounding to the nearest representable value with ties to even.
    u = int.from_bytes(struct.pack("<f", value), "little")
    return (u + 0x7fff + ((u >> 16) & 1)) >> 16


def verify_matrix(kernel, mlir=True, dtype="f32"):
    scalar = ctypes.c_float if dtype == "f32" else ctypes.c_uint16
    index = ctypes.c_int64
    pointer = ctypes.POINTER(scalar)
    memref = [pointer, pointer, index, index, index]
    kernel.argtypes = (memref * 3 if mlir else [pointer] * 3) + [ctypes.c_int32] * 3
    kernel.restype = None
    shapes = ((0, 3, 9), (2, 0, 9), (2, 3, 0), (1, 1, 1), (1, 129, 63),
              (15, 16, 17), (31, 15, 31), (32, 32, 32), (33, 17, 35),
              (37, 34, 1), (65, 48, 63), (97, 5, 66))
    for m, k, n in shapes:
        # Products are exact in FP32. An implementation that spills narrowed
        # partial sums into C will disagree on the longer contractions.
        left = [((i * 31) % 137 - 68) / 64 for i in range(m*k)]
        right = [((i * 41) % 133 - 66) / 64 for i in range(k*n)]
        a = (scalar * (m*k))(*(matrix_bits(x, dtype) for x in left))
        b = (scalar * (k*n))(*(matrix_bits(x, dtype) for x in right))
        if m == k == n:
            right, b = left, a
        guard = [matrix_bits(-9876.0, dtype)] * 19
        c = (scalar * (m*n + len(guard)))(*([matrix_bits(-999.0, dtype)] * (m*n) + guard))
        args = (a, b, c)
        if mlir:
            args = [arg for buf, size in zip(args, (m*k, k*n, m*n))
                    for arg in (buf, buf, 0, size, 1)]
        kernel(*args, m, k, n)
        for i in range(m*n):
            value = sum(left[i//n*k+p] * right[p*n+i%n] for p in range(k))
            expected = matrix_bits(value, dtype)
            if c[i] != expected:
                raise SystemExit(f"Matmul {dtype} {m,k,n} [{i}] expected {expected}, got {c[i]}")
        if list(c[m*n:]) != guard:
            raise SystemExit(f"Matmul {dtype} {m,k,n} overwrote a guard")
    print(f"Matrix {dtype} passed {len(shapes)} shapes including tails and shared reads.")


def verify_matrices(library, mlir=True):
    for name, dtype in (("Matmul", "f32"), ("MatmulHalf", "f16"), ("MatmulBFloat", "bf16")):
        verify_matrix(getattr(library, name), mlir=mlir, dtype=dtype)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--llvm-bin", type=Path, help="Directory with mlir-opt, mlir-translate and clang")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-mlir-") as temp:
        verify(compile_ir(args, Path(temp), "GpuTile").AffineRelu)
        library = compile_ir(args, Path(temp), "TorchMatmul")
        verify_rows(library)
        verify_matrices(library)


if __name__ == "__main__":
    main()
