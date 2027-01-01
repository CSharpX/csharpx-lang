"""Check native CUDA ABI offsets, sizes, alignment and constants without linking a driver."""
import argparse
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
FILES = ("Cuda", "Streams", "Graphs", "Memory", "Managed", "Pools", "Volume", "Arrays", "Launch", "GraphNodes", "GraphDag", "GraphData", "GraphUpdate", "GraphGeneric", "GraphDot", "Attributes", "GraphFrontier", "GraphEvents", "GraphUsers", "GraphMemory", "Textures", "PortableTextures", "DriverInterop", "Ipc", "CpuIpc", "Symbols", "ExternalResources", "GraphConditional", "DeviceControl", "DeviceProperties", "Peers")
TYPES = ("cudaIpcMemHandle_t", "cudaIpcEventHandle_t", "cudaAsyncNotificationInfo_t", "cudaKernelNodeParams", "cudaHostNodeParams", "cudaMemsetParams", "cudaGraphEdgeData",
         "cudaGraphInstantiateParams", "cudaGraphExecUpdateResultInfo",
         "cudaAccessPolicyWindow", "cudaLaunchMemSyncDomainMap", "cudaLaunchAttributeValue", "cudaLaunchAttribute",
         "cudaGraphNodeParams", "cudaConditionalNodeParams", "cudaKernelNodeParamsV2", "cudaMemsetParamsV2", "cudaHostNodeParamsV2",
         "cudaMemcpyNodeParams", "cudaChildGraphNodeParams", "cudaEventWaitNodeParams", "cudaEventRecordNodeParams",
         "dim3", "cudaLaunchParams", "cudaLaunchConfig_t", "cudaFuncAttributes", "cudaUUID_t", "cudaDeviceProp", "cudaPos", "cudaExtent", "cudaPitchedPtr",
         "cudaMemcpy3DParms", "cudaMemcpy3DPeerParms", "cudaPointerAttributes", "cudaMemLocation",
         "cudaMemAllocNodeParams", "cudaMemAllocNodeParamsV2", "cudaMemFreeNodeParams",
         "cudaMemPoolProps", "cudaMemAccessDesc", "cudaMemPoolPtrExportData",
         "cudaChannelFormatDesc", "cudaArrayMemoryRequirements", "cudaArraySparseProperties",
         "cudaResourceDesc", "cudaTextureDesc", "cudaResourceViewDesc",
         "cudaExternalMemoryHandleDesc", "cudaExternalMemoryBufferDesc", "cudaExternalMemoryMipmappedArrayDesc",
         "cudaExternalSemaphoreHandleDesc", "cudaExternalSemaphoreSignalParams", "cudaExternalSemaphoreWaitParams",
         "cudaExternalSemaphoreSignalNodeParams", "cudaExternalSemaphoreWaitNodeParams",
         "cudaExternalSemaphoreSignalNodeParamsV2", "cudaExternalSemaphoreWaitNodeParamsV2")


def run(*cmd):
    result = subprocess.run(cmd, text=True, capture_output=True, timeout=120)
    if result.returncode:
        raise SystemExit(f"{cmd[0]} failed\n{result.stdout}{result.stderr}")
    return result.stdout.strip().splitlines()


def generate(work):
    text = ""
    for file in FILES:
        src = ROOT / "runtime" / "gpu" / (file + ".csxx")
        text += src.read_text(encoding="utf-8")
        shutil.copy(src, work / src.name)
    (work / "Probe.csxxproj").write_text(
        '<Project Sdk="CSharpX.Sdk"><PropertyGroup><DefineConstants>CSXX_NVIDIA</DefineConstants>'
        '</PropertyGroup></Project>\n', encoding="utf-8")
    c = ["#include <cuda_runtime_api.h>", "#include <stddef.h>", "#include <stdio.h>",
         "int main(void) {"]
    cs = ["using System;", "unsafe {"]
    align = []
    labels = []

    def check(label, native, managed):
        labels.append(label)
        c.append(f'printf("%lld\\n", (long long)({native}));')
        cs.append(f"Console.WriteLine((long)({managed}));")

    count = 0

    def external_fields(ty, name, root, typ, path):
        # Walk anonymous C subobjects using their named CSharpX types.
        # Check both array lengths and every overlaid union member.
        nonlocal count
        inner = re.search(rf"\bstruct {typ}\s*\{{(.*?)\n\}}", text, re.DOTALL)
        for sub_type, sub, length in re.findall(r"public (?:fixed )?(\w+) (@?\w+)(?:\[(\d+)\])?;", inner[1]):
            member = path + "." + sub
            native = member.replace("@", "")
            count += 1
            suffix = "[0]" if length else ""
            check(f"{name}.{native} offset", f"offsetof({ty},{native})",
                  f"(long)(nint)(&{root}.{member}{suffix}) - (long)(nint)(&{root})")
            check(f"{name}.{native} size", f"sizeof((({ty}*)0)->{native})",
                  f"sizeof({sub_type}) * {length or 1}")
            if sub_type.startswith("cudaExternal"):
                external_fields(ty, name, root, sub_type, member)

    for i, name in enumerate(TYPES):
        ty = name if name in ("cudaIpcMemHandle_t", "cudaIpcEventHandle_t", "cudaAsyncNotificationInfo_t", "cudaUUID_t", "cudaLaunchConfig_t", "cudaGraphEdgeData",
                              "cudaLaunchMemSyncDomainMap", "cudaLaunchAttributeValue", "cudaLaunchAttribute",
                              "cudaGraphInstantiateParams", "cudaGraphExecUpdateResultInfo") else f"struct {name}"
        match = re.search(rf"\bstruct {name}\s*\{{(.*?)\n\}}", text, re.DOTALL)
        if not match:
            raise SystemExit(f"missing declaration of {name}")
        fields = re.findall(r"public (?:fixed )?(\w+) (@?\w+)(?:\[(\d+)\])?;", match[1])
        if not fields:
            raise SystemExit(f"no fields found for {name}")
        align.append(f"struct Align{i} {{ public byte prefix; public {name} value; }}")
        cs += [f"{name} s{i} = default;", f"Align{i} a{i} = default;"]
        check(name + " size", f"sizeof({ty})", f"sizeof({name})")
        check(name + " alignment", f"_Alignof({ty})",
              f"(long)(nint)(&a{i}.value) - (long)(nint)(&a{i})")
        for elem, field, length in fields:
            count += 1
            suffix = "[0]" if length else ""
            native_field = field.lstrip("@")
            check(f"{name}.{field} offset", f"offsetof({ty},{native_field})",
                  f"(long)(nint)(&s{i}.{field}{suffix}) - (long)(nint)(&s{i})")
            check(f"{name}.{field} size", f"sizeof((({ty}*)0)->{native_field})",
                  f"sizeof({elem}) * {length or 1}")
            if name.startswith("cudaExternal") and elem.startswith("cudaExternal"):
                external_fields(ty, name, f"s{i}", elem, field)
            if name == "cudaResourceDesc" and field == "res":
                for variant, member in (("Array","array"), ("Mipmap","mipmap"),
                                        ("Linear","linear"), ("Pitch2D","pitch2D")):
                    inner = re.search(rf"\bstruct cudaResource{variant}\s*\{{(.*?)\n\}}", text, re.DOTALL)
                    for sub_type, sub in re.findall(r"public (\w+) (\w+);", inner[1]):
                        count += 1
                        path = f"res.{member}.{sub}"
                        check(f"{name}.{path} offset", f"offsetof({ty},{path})",
                              f"(long)(nint)(&s{i}.{path}) - (long)(nint)(&s{i})")
                        check(f"{name}.{path} size", f"sizeof((({ty}*)0)->{path})", f"sizeof({sub_type})")
            if name == "cudaLaunchAttributeValue" and field in (
                    "programmaticEvent", "launchCompletionEvent", "deviceUpdatableKernelNode", "clusterDim"):
                inner = re.search(rf"\bstruct {elem}\s*\{{(.*?)\n\}}", text, re.DOTALL)
                for sub_type, sub in re.findall(r"public (\w+) (@?\w+);", inner[1]):
                    path = native_field + "." + sub.lstrip("@")
                    count += 1
                    check(f"{name}.{path} offset", f"offsetof({ty},{path})",
                          f"(long)(nint)(&s{i}.{field}.{sub}) - (long)(nint)(&s{i})")
                    check(f"{name}.{path} size", f"sizeof((({ty}*)0)->{path})", f"sizeof({sub_type})")
    constants = re.findall(r"\bpublic const (?:u?int|ulong) (cuda\w+) =", text)
    for name in constants:
        check(name, name, "Cuda." + name)
    c += ["return 0;", "}"]
    cs += ["}", *align]
    (work / "Probe.c").write_text("\n".join(c) + "\n", encoding="utf-8")
    (work / "Program.csxx").write_text("\n".join(cs) + "\n", encoding="utf-8")
    return labels, count, len(constants)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--cuda-include", type=Path, required=True,
                        help="CUDA 12.6 include directory with cuda_runtime_api.h and crt/")
    parser.add_argument("--cc", default="cc")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-cuda-layout-") as tmp:
        work = Path(tmp)
        labels, fields, constants = generate(work)
        exe = work / "abi"
        run(args.cc, "-std=c11", "-I", args.cuda_include, work / "Probe.c", "-o", exe)
        expected = run(exe)
        for opt in ([], ["--release"]):
            values = run(args.compiler, "run", work, *opt)
            if len(values) != len(labels) or len(expected) != len(labels):
                raise SystemExit(f"expected {len(labels)} lines, got {len(expected)} C and {len(values)} CSharpX")
            errors = [f"{label}: C={want}, CSharpX={got}"
                      for label, want, got in zip(labels, expected, values) if want != got]
            if errors:
                raise SystemExit("\n".join(errors))
            profile = "Release" if opt else "Debug"
            print(f"PASS {profile} CUDA layouts: {len(TYPES)} types, {fields} fields, {constants} constants")


if __name__ == "__main__":
    main()
