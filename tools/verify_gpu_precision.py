"""Bitwise FP16/BF16 conversion oracle for CSharpX host and GPU programs.

Requires NumPy and CPU PyTorch for test data only. Compare signaling NaNs
by classification, since conversions can quiet them or change the payload.
"""
import argparse
from pathlib import Path
import shutil
import subprocess
import tempfile

import numpy as np
import torch

ROOT = Path(__file__).resolve().parents[1]
PROGRAM = """
using System;
using System.IO;
using CSharpX;
#if CSXX_GPU_HOST
using System.Runtime.InteropServices;
using static Cuda;
#endif
byte[] data = File.ReadAllBytes("input.bin");
int n = data.Length / @BYTES@;
byte[] result = new byte[n*4];
#if CSXX_GPU_HOST
nint host = IntPtr.Zero;
nint x = IntPtr.Zero;
nint h = IntPtr.Zero;
nint b = IntPtr.Zero;
Check(cudaInit(0));
try
{
    ulong bytes = (ulong)data.Length;
    Check(cudaMallocHost(out host,bytes));
    Check(cudaMalloc(out x,bytes));
    Check(cudaMalloc(out h,(ulong)n*2UL));
    Check(cudaMalloc(out b,(ulong)n*2UL));
    Marshal.Copy(data,0,host,data.Length);
    Check(cudaMemcpy(x,host,bytes,cudaMemcpyHostToDevice));
    Check(Kernels.Pack((n+255)/256,256,x,h,b,n));
    Check(cudaDeviceSynchronize());
    Check(cudaMemcpy(host,h,(ulong)n*2UL,cudaMemcpyDeviceToHost));
    Marshal.Copy(host,result,0,n*2);
    Check(cudaMemcpy(host,b,(ulong)n*2UL,cudaMemcpyDeviceToHost));
    Marshal.Copy(host,result,n*2,n*2);
}
finally
{
    cudaDeviceSynchronize();
    if (b != IntPtr.Zero) cudaFree(b);
    if (h != IntPtr.Zero) cudaFree(h);
    if (x != IntPtr.Zero) cudaFree(x);
    if (host != IntPtr.Zero) cudaFreeHost(host);
    cudaShutdown(0);
}
#else
for (int i = 0; i < n; i++) {
    @CONVERT@
    result[i*2] = (byte)h;
    result[i*2+1] = (byte)(h >> 8);
    result[n*2+i*2] = (byte)b;
    result[n*2+i*2+1] = (byte)(b >> 8);
}
#endif
File.WriteAllBytes("result.bin",result);
"""


def program(double):
    code = """Half x = (Half)BitConverter.ToDouble(data,i*8);
    ushort h = BitConverter.HalfToUInt16Bits(x);
    ushort b = (ushort)x;""" if double else """float x = BitConverter.ToSingle(data,i*4);
    ushort h = BitConverter.HalfToUInt16Bits((Half)x);
    ushort b = BitConverter.BFloat16ToUInt16Bits((BFloat16)x);"""
    return PROGRAM.replace("@BYTES@", "8" if double else "4").replace("@CONVERT@", code)


def cases():
    # Every finite FP16 transition. 65520 is the midpoint at overflow.
    values = np.arange(0x7c00, dtype=np.uint16).view(np.float16).astype(np.float32)
    half = np.append((values[:-1] + values[1:]) * np.float32(0.5), np.float32(65520))
    bf = ((np.arange(0x7f80, dtype=np.uint32) << 16) | 0x8000).view(np.float32)
    ties = np.concatenate([half, -half, bf, -bf])
    special = np.array([0, 0x80000000, 0x7f800000, 0xff800000, 0x7f800001, 0xff800001,
                        0x7fffffff, 0xffffffff], dtype=np.uint32)
    random = np.random.default_rng(893).integers(0, 1 << 32, 131071, dtype=np.uint32)
    return np.concatenate([ties, np.nextafter(ties, np.float32(-np.inf)),
                           np.nextafter(ties, np.float32(np.inf)), special.view(np.float32),
                           random.view(np.float32)])


def double_cases():
    fp16 = np.arange(0x7c00, dtype=np.uint16).view(np.float16).astype(np.float64)
    midpoints = np.append((fp16[:-1] + fp16[1:]) / 2, 65520.0)
    ties = np.concatenate([midpoints, -midpoints])
    specials = np.array([0, 1 << 63, 0x7ff0000000000000, 0xfff0000000000000,
                         0x7ff0000000000001, 0xfff0000000000001], dtype=np.uint64)
    rng = np.random.default_rng(107)
    random = rng.integers(0, 1 << 64, 65537, dtype=np.uint64).view(np.float64)
    return np.concatenate([ties, np.nextafter(ties, -np.inf), np.nextafter(ties, np.inf),
                           specials.view(np.float64), random])


def verify(compiler, folder, backend, inputs, expected):
    (folder / "result.bin").unlink(missing_ok=True)
    cmd = ["run", "Program.csxx"] if backend == "native" else ["gpu", "run", ".", "--backend", backend]
    subprocess.run([compiler, *cmd, "--release"], cwd=folder, check=True, timeout=300)
    actual = np.fromfile(folder / "result.bin", dtype="<u2").reshape(2, len(inputs))
    wide = inputs.dtype == np.float64
    types = ("FP16", "UInt16") if wide else ("FP16", "BF16")
    for name, row, ref, infinity in zip(types, actual, expected, (0x7c00, 0x7f80)):
        wrong = row != ref
        if name != "UInt16":
            wrong = np.where(np.isnan(inputs), (row & 0x7fff) <= infinity, wrong)
        if wrong.any():
            i = np.flatnonzero(wrong)[0]
            raise SystemExit(f"{backend} {name} input {inputs.view(np.uint64 if wide else np.uint32)[i]:08x}, "
                             f"expected {ref[i]:04x}, got {row[i]:04x}, {wrong.sum()} errors")
    print(f"{backend} passed {len(inputs)} {inputs.dtype} inputs to {types}.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--backend", action="append",
                        choices=("native", "cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"))
    args = parser.parse_args()
    torch.set_num_threads(1)
    inputs = cases()
    with np.errstate(over="ignore", invalid="ignore"):
        fp = inputs.astype(np.float16).view(np.uint16)
    bf = torch.from_numpy(inputs).to(torch.bfloat16).view(torch.uint16).numpy()
    with tempfile.TemporaryDirectory(prefix="csxx-mixed-") as tmp:
        folder = Path(tmp)
        (folder / "Program.csxx").write_text(program(False), encoding="utf-8")
        shutil.copy2(ROOT / "examples/GpuPrecision/Kernels.csxx", folder)
        inputs.astype("<f4", copy=False).tofile(folder / "input.bin")
        for backend in args.backend or ["native", "cpu"]:
            verify(args.compiler.resolve(), folder, backend, inputs, (fp, bf))
        # Ascend rejects double precision at the type-check boundary.
        supported = [b for b in (args.backend or ["native", "cpu"]) if not b.startswith("ascend")]
        if supported:
            wide = double_cases()
            with np.errstate(over="ignore", invalid="ignore"):
                narrow = wide.astype(np.float16)
                promoted = np.nan_to_num(narrow.astype(np.float64), nan=0,
                                         posinf=2147483647.0, neginf=-2147483648.0)
                integers = promoted.astype(np.int32).astype(np.uint16)
            (folder / "Program.csxx").write_text(program(True), encoding="utf-8")
            shutil.copy2(ROOT / "tests/gpu/DoubleCasts.csxx", folder / "Kernels.csxx")
            wide.astype("<f8", copy=False).tofile(folder / "input.bin")
            for backend in supported:
                verify(args.compiler.resolve(), folder, backend, wide, (narrow.view(np.uint16), integers))


if __name__ == "__main__":
    main()
