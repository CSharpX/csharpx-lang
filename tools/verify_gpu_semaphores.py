"""Check Linux DRM syncobj interoperability from an independent owner.

Exit 77 means that a DRM prerequisite is absent. Nothing is simulated. Use
--check-only to validate the common CSharpX program on hosts without DRM.
"""
import argparse
from contextlib import ExitStack
import ctypes as c
import errno
import os
from pathlib import Path
import subprocess
import sys
import tempfile

POINT = 0x100000003
KERNEL = """
static unsafe class Kernels
{
    public static void Stamp(int* output)
    {
        if (threadIdx.x == 0) output[0] = 1234567;
    }
}
"""
PROGRAM = """
using System;
using static Cuda;

int device = int.Parse(args[2]);
nint stream = IntPtr.Zero;
nint binary = IntPtr.Zero;
nint timeline = IntPtr.Zero;
nint buf = IntPtr.Zero;
Check(cudaInit(device));
try
{
    cudaExternalSemaphoreHandleDesc d = default;
    d.type = cudaExternalSemaphoreHandleTypeOpaqueFd;
    d.handle.fd = int.Parse(args[0]);
    Check(cudaImportExternalSemaphore(out binary,ref d));
    d.type = cudaExternalSemaphoreHandleTypeTimelineSemaphoreFd;
    d.handle.fd = int.Parse(args[1]);
    Check(cudaImportExternalSemaphore(out timeline,ref d));
    Check(cudaStreamCreate(out stream));
    Check(cudaMalloc(out buf,32UL));
    unsafe
    {
        cudaExternalSemaphoreWaitParams wait = default;
        cudaExternalSemaphoreSignalParams signal = default;
        signal.@params.fence.value = 0x100000003UL;
        Check(cudaWaitExternalSemaphoresAsync((nint)(&binary),(nint)(&wait),1U,stream));
        Check(Kernels.Stamp(1,1,buf,stream));
        Check(cudaSignalExternalSemaphoresAsync((nint)(&timeline),(nint)(&signal),1U,stream));
        Check(cudaStreamSynchronize(stream));
        int result = 0;
        Check(cudaMemcpy((nint)(&result),buf,4UL,cudaMemcpyDeviceToHost));
        if (result != 1234567) throw new Exception("Kernel did not complete");
    }
}
finally
{
    if (stream != IntPtr.Zero) cudaStreamSynchronize(stream);
    if (timeline != IntPtr.Zero) cudaDestroyExternalSemaphore(timeline);
    if (binary != IntPtr.Zero) cudaDestroyExternalSemaphore(binary);
    if (buf != IntPtr.Zero) cudaFree(buf);
    if (stream != IntPtr.Zero) cudaStreamDestroy(stream);
    cudaShutdown(device);
}
"""


def skip(reason):
    print(f"SKIP {reason}", file=sys.stderr)
    raise SystemExit(77)


def check(status, operation):
    if status != 0:
        raise RuntimeError(f"{operation} returned {status}")


def render_node(lib, stack):
    for minor in range(128, 192):
        fd = lib.drmOpenRender(minor)
        if fd < 0:
            continue
        supported = c.c_uint64()
        if all(lib.drmGetCap(fd, c.c_uint64(cap), c.byref(supported)) == 0 and supported.value
               for cap in (0x13, 0x14)):
            stack.callback(lib.drmClose, fd)
            return fd
        lib.drmClose(fd)
    skip("no accessible render node with DRM_CAP_SYNCOBJ and DRM_CAP_SYNCOBJ_TIMELINE")


def export_object(lib, stack, fd, signaled):
    key = c.c_uint32()
    check(lib.drmSyncobjCreate(fd, int(signaled), c.byref(key)), "drmSyncobjCreate")
    stack.callback(lib.drmSyncobjDestroy, fd, key)
    opaque = c.c_int(-1)
    check(lib.drmSyncobjHandleToFD(fd, key, c.byref(opaque)), "drmSyncobjHandleToFD")
    stack.callback(os.close, opaque.value)
    return key, opaque.value


def exercise(lib, program, device, timeout):
    with ExitStack() as stack:
        fd = render_node(lib, stack)
        binary, ready = export_object(lib, stack, fd, True)
        timeline, done = export_object(lib, stack, fd, False)
        first = c.c_uint32()

        def binary_wait():
            return lib.drmSyncobjWait(fd, c.byref(binary), 1, c.c_int64(0), 2, c.byref(first))

        check(binary_wait(), "initial binary wait")
        subprocess.run([program, str(ready), str(done), str(device)], check=True,
                       pass_fds=(ready, done), timeout=timeout)
        value = c.c_uint64()
        check(lib.drmSyncobjQuery(fd, c.byref(timeline), c.byref(value), 1), "drmSyncobjQuery")
        if value.value != POINT:
            raise RuntimeError(f"owner observed timeline {value.value}, expected {POINT}")
        status = binary_wait()
        if status != -errno.ETIME:
            raise RuntimeError(f"binary fence did not reset, zero-time wait returned {status}")
        print(f"Independent owner verified binary reset and timeline point {POINT}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csxx")
    parser.add_argument("--backend", choices=("cpu", "ascend", "ascend-a2", "ascend-a3"), default="cpu")
    parser.add_argument("--device", type=int, default=0)
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--check-only", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-drm-") as scratch:
        root = Path(scratch)
        (root / "Kernels.csxx").write_text(KERNEL)
        (root / "Program.csxx").write_text(PROGRAM)
        action = "check" if args.check_only else "build"
        cmd = [args.csxx, "gpu", action, str(root), "--backend", args.backend]
        if args.check_only:
            subprocess.run(cmd, check=True)
            return
        if not sys.platform.startswith("linux"):
            skip("Linux DRM is required")
        try:
            lib = c.CDLL("libdrm.so.2")
            for symbol in ("drmOpenRender", "drmGetCap", "drmClose", "drmSyncobjCreate",
                           "drmSyncobjHandleToFD", "drmSyncobjQuery", "drmSyncobjWait",
                           "drmSyncobjDestroy"):
                getattr(lib, symbol)
        except (OSError, AttributeError) as err:
            skip(str(err))
        program = subprocess.check_output([*cmd, "--release"], text=True).strip().splitlines()[-1]
        exercise(lib, program, args.device, args.timeout)


if __name__ == "__main__":
    main()
