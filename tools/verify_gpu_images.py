#!/usr/bin/env python3
"""Run generated Ascend images, device symbols and conditional graphs on a CPU CANN model."""

import argparse
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CASES = [
    (ROOT/"examples/GpuTextures/Kernels.csxx", ROOT/"examples/GpuTextures/Program.csxx",
     "Surface, texture, linear fetch and mip filtering passed"),
    (ROOT/"tests/gpu/TextureOps.csxx", ROOT/"tests/gpu/TextureSampling.csxx",
     "Image dimensions, formats and boundaries passed"),
    (ROOT/"examples/GpuSymbols/Kernels.csxx", ROOT/"examples/GpuSymbols/Program.csxx",
     "Device symbols passed 64 values and 5 launches"),
    (ROOT/"examples/GpuConditional/Kernels.csxx", ROOT/"examples/GpuConditional/Program.csxx",
     "Conditional graph passed 5 launches and 17 iterations"),
    (ROOT/"examples/GpuConditional/Kernels.csxx", ROOT/"tests/gpu/AscendConditional.csxx",
     "Conditional failure recovery passed"),
]


def output(*cmd):
    return subprocess.check_output(cmd, text=True, timeout=180)


def model(code):
    code = re.sub(r'^#include "(acl|simt_api|c_api)/.*"$', "", code, flags=re.M)
    if "<<<1, 0, stream>>>" in code:
        # The host compiler would normally marshal device pointers at
        # <<<...>>>. Mark only pointer parameters of this simulated bridge.
        code = re.sub(r'^extern "C" int gpu_launch_.*$', lambda m: re.sub(
            r'\b(\w+)\* ((?:v|csxx_data)\d+)\b',r'__gm__ \1* \2',m[0]),code,flags=re.M)
        code = code.replace("<<<1, 0, stream>>>", "")
    # Preserve the emitted scalar grid loops. The SIMT code expects
    # built-in coordinates supplied by the device launch instead.
    launch = "<<<dim3(gx, gy, gz), dim3(bx, by, bz), 0, stream>>>"
    loops = "".join(f"for ({v}Idx.{d}=0; {v}Idx.{d}<{size}{d}; ++{v}Idx.{d})\n"
                    for v,size in [("block","g"),("thread","b")] for d in "zyx")
    code = re.sub(r"(gpu_\w+)" + re.escape(launch), loops + r"\1", code)
    if "<<<" in code:
        raise RuntimeError("unrecognized image launch")
    return '#include "image_model.hpp"\n' + code


def run(args, target, kernels, host, expected, work):
    flags = [kernels, "--backend", target]
    source = model(output(args.compiler, "gpu", "emit", *flags))
    if host.name == "AscendConditional.csxx":
        source = "#define CONDITION_FAILURES\n" + source
    elif host.parent.name == "GpuConditional":
        source = "#define CONDITION_COUNTS\n" + source
    lib = work / ("libimages.dylib" if sys.platform == "darwin" else "libimages.so")
    subprocess.run([args.clang, "-std=c++17", "-shared", "-fPIC", "-O2", "-Werror",
                    "-I", ROOT/"tests/gpu", "-x", "c++", "-", "-o", lib],
                   input=source, text=True, check=True, timeout=90)
    bindings = output(args.compiler, "gpu", "bindings", *flags)
    bridge = re.search(r'\[DllImport\("(.+?)", EntryPoint = "gpu_invoke_host"', bindings)[1]
    (work/"Bindings.csxx").write_text(bindings.replace(bridge,str(lib)))
    flags = "CSXX_GPU_HOST;CSXX_ASCEND"
    if "__csxxSymbolBytes(" in bindings:
        flags += ";CSXX_GPU_SYMBOLS"
    if target != "ascend":
        flags += ";CSXX_ASCEND_A2"
    (work/"Images.csxxproj").write_text(
        '<Project Sdk="CSharpX.Sdk"><PropertyGroup><DefineConstants>'
        + flags + '</DefineConstants></PropertyGroup></Project>\n')
    for path in (ROOT/"runtime/gpu").glob("*.csxx"):
        contents = path.read_text().replace('"ascendcl"',f'"{lib}"')
        (work/path.name).write_text(contents)
    (work/"Program.csxx").write_text(host.read_text())
    result = output(args.compiler, "run", work, "--release").strip()
    if result != expected:
        raise RuntimeError(f"unexpected {target} output {result!r}")
    print(f"{target} host model: {result}",flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--clang", default="clang++")
    parser.add_argument("--backend", choices=("ascend","ascend-a2","ascend-a3"), action="append")
    args = parser.parse_args()
    for target in args.backend or ("ascend","ascend-a2","ascend-a3"):
        for case in CASES:
            with tempfile.TemporaryDirectory(prefix="csxx-image-") as d:
                run(args,target,*case,Path(d))


if __name__ == "__main__":
    main()
