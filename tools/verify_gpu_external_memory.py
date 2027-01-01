"""Exercise host-backed external memory with an independent FD producer.

The child runs the generated kernel. The producer checks both suballocations,
their neighbors and the unchanged seek position after the child exits.
"""
import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

SIZE = 8192
INPUT = 128
OUTPUT = 4096
COUNT = 513
KERNEL = """
static unsafe class Kernels
{
    public static void Transform(int* x, int* y, int n)
    {
        BlockRead(x,n);
        BlockWrite(y,n);
        int i = threadIdx.x+blockIdx.x*blockDim.x;
        if (i < n) y[i] = x[i]*3-7;
    }
}
"""
PROGRAM = """
using System;
using static Cuda;

int device = int.Parse(args[1]);
Check(cudaInit(device));
nint stream = IntPtr.Zero;
nint key = IntPtr.Zero;
nint input = IntPtr.Zero;
nint output = IntPtr.Zero;
try
{
    cudaExternalMemoryHandleDesc file = default;
    file.type = cudaExternalMemoryHandleTypeOpaqueFd;
    file.handle.fd = int.Parse(args[0]);
    file.size = 8192UL;
    Check(cudaImportExternalMemory(out key,ref file));
    var view = new cudaExternalMemoryBufferDesc { offset=128UL, size=513UL*4UL };
    Check(cudaExternalMemoryGetMappedBuffer(out input,key,ref view));
    view.offset = 4096UL;
    view.size += 8UL;
    Check(cudaExternalMemoryGetMappedBuffer(out output,key,ref view));
    Check(cudaStreamCreate(out stream));
    Check(cudaMemsetAsync(output,0x25,view.size,stream));
    Check(Kernels.Transform(5,128,input,output,513,stream));
    Check(cudaMemcpyAsync(IntPtr.Add(output,513*4),IntPtr.Add(output,512*4),4UL,
                          cudaMemcpyDeviceToDevice,stream));
    Check(cudaStreamSynchronize(stream));
    Check(cudaFree(output));
    output = IntPtr.Zero;
    Check(cudaFree(input));
    input = IntPtr.Zero;
    Check(cudaDestroyExternalMemory(key));
    key = IntPtr.Zero;
}
finally
{
    if (stream!=IntPtr.Zero) cudaStreamSynchronize(stream);
    if (output!=IntPtr.Zero) cudaFree(output);
    if (input!=IntPtr.Zero) cudaFree(input);
    if (key!=IntPtr.Zero) cudaDestroyExternalMemory(key);
    if (stream!=IntPtr.Zero) cudaStreamDestroy(stream);
    cudaShutdown(device);
}
"""


@contextmanager
def allocation():
    if sys.platform.startswith("linux"):
        import fcntl
        fd = os.memfd_create("csharpx-mapping", os.MFD_ALLOW_SEALING | os.MFD_CLOEXEC)
        try:
            os.ftruncate(fd, SIZE)
            fcntl.fcntl(fd, fcntl.F_ADD_SEALS, fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_GROW)
            yield fd
        finally:
            os.close(fd)
    elif sys.platform == "darwin":
        with tempfile.TemporaryFile() as file:
            file.truncate(SIZE)
            yield file.fileno()
    else:
        raise SystemExit("Requires Linux memfd or a Darwin temporary file")


def exercise(program, device, timeout):
    data = bytearray([0x5a])*SIZE
    for i in range(COUNT):
        struct.pack_into("<i", data, INPUT+4*i, 19*i-39)
    with allocation() as fd:
        if os.pwrite(fd, data, 0) != SIZE:
            raise SystemExit("short write to the shared allocation")
        os.lseek(fd, 13, os.SEEK_SET)
        subprocess.run([program, str(fd), str(device)], pass_fds=(fd,), check=True, timeout=timeout)
        if os.lseek(fd, 0, os.SEEK_CUR) != 13:
            raise SystemExit("import changed the producer's file cursor")
        got = os.pread(fd, SIZE, 0)
    if len(got) != SIZE:
        raise SystemExit("short read of the shared allocation")
    for i in range(COUNT+1):
        value = (19*min(i, COUNT-1)-39)*3-7
        struct.pack_into("<i", data, OUTPUT+4*i, value)
    struct.pack_into("<I", data, OUTPUT+4*(COUNT+1), 0x25252525)
    if data != got:
        first = next(i for i in range(SIZE) if data[i] != got[i])
        raise SystemExit(f"shared byte {first} produced {got[first]}, expected {data[first]}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csxx")
    parser.add_argument("--backend", choices=("cpu", "ascend", "ascend-a2", "ascend-a3"), default="cpu")
    parser.add_argument("--device", type=int, default=0)
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--check-only", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-fd-") as scratch:
        root = Path(scratch)
        (root / "Kernels.csxx").write_text(KERNEL)
        (root / "Program.csxx").write_text(PROGRAM)
        action = "check" if args.check_only else "build"
        cmd = [args.csxx, "gpu", action, str(root), "--backend", args.backend]
        if args.check_only:
            subprocess.run(cmd, check=True)
            return
        program = subprocess.check_output([*cmd, "--release"], text=True).strip().splitlines()[-1]
        exercise(program, args.device, args.timeout)
        print(f"{args.backend} shared {SIZE} bytes with an independent producer, {COUNT} outputs verified")


if __name__ == "__main__":
    main()
