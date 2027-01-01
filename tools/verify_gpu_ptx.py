"""Cross-compile emitted CUDA using an LLVM build with NVPTX and CUDA headers."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
EXAMPLES = ("GpuVectorAdd", "GpuIpc", "GpuPoolIpc", "GpuSymbols", "GpuConditional", "GpuBlocks", "GpuTile", "GpuGroupedTiles", "GpuOptimizer", "GpuReduction", "GpuAtomics", "GpuGridAtomics", "GpuAtomicScatter", "GpuPitch", "GpuGeneric", "GpuMixed", "GpuStreams",
            "GpuCollectives", "GpuPrecision", "GpuVolume", "GpuMatmul", "GpuDevices", "GpuMemory", "GpuManaged",
            "GpuScratch", "GpuDescriptors", "GpuGraph", "GpuGraphMemory", "GpuCapture", "GpuPools", "GpuHost", "GpuArrays", "GpuTextures", "GpuLaunch", "GpuGridSync", "GpuDag", "TorchMatmul")

# Cover intrinsics with runtime inputs to keep constant folding from dropping
# the calls before device lowering. Also exercise pointer and bool arguments.
MATH = {
    "x": "sqrtf rsqrtf cbrtf expf exp2f expm1f logf log2f log10f log1pf logbf "
         "fabsf sinf cosf tanf asinf acosf atanf sinhf coshf tanhf asinhf acoshf "
         "atanhf erff erfcf tgammaf lgammaf nearbyintf rintf roundf floorf ceilf truncf",
    "x, y": "atan2f hypotf powf fminf fmaxf fdimf fmodf remainderf copysignf nextafterf",
    "x, y, x": "fmaf",
    "x, 3": "ldexpf scalbnf",
}


def math_probe(directory):
    calls = [f"{name}({args})" for args, names in MATH.items() for name in names.split()]
    source = directory / "Math.csxx"
    assignments = "\n".join(f"    data[{i}] = {call};" for i, call in enumerate(calls))
    source.write_text(
        "static unsafe class Kernels {\n"
        "  public static void Functions(float* data, float x, float y) {\n"
        + assignments + "\n  }\n"
        "  public static void Precision(double* data, bool flag) {\n"
        "    data[0] = flag ? data[0] % 16777217.0 : -data[0];\n"
        "  }\n}\n", encoding="utf-8"
    )
    return source


def verify_parameters(compiler, source, flags, name, ptx):
    plan = json.loads(subprocess.check_output(
        [compiler, "gpu", "plan", source, "--backend", "nvidia", *flags]))
    found = set()
    for signature in re.finditer(r"\.visible\s+\.entry\s+(\w+)\s*\(([^)]*)\)", ptx):
        symbol, params = signature.groups()
        # Only kernels at global scope are generated. Read the identifier
        # length from Clang's Itanium name, excluding the argument encoding.
        prefix = re.match(r"_Z(\d+)", symbol)
        if prefix:
            symbol = symbol[prefix.end():prefix.end()+int(prefix[1])]
        entry = symbol.removeprefix("gpu_")
        abi = plan["launch_abi"].get(entry)
        if not abi or entry in found:
            raise RuntimeError(f"{name} unexpected PTX entry {symbol}")
        found.add(entry)
        actual = [int(n) for n in re.findall(r"\.param\s+\.[subf](\d+)\b", params)]
        expected = [8*leaf["raw_bytes"] for leaf in abi["parameters"]]
        if actual != expected or params.count(".param") != len(expected):
            raise RuntimeError(f"{name}.{entry} PTX {actual} disagrees with gpu plan {expected}")
        if entry == "BroadcastMatmulDouble":
            # Inspect just this entry. Other kernels have both FP32 and
            # FP64 arithmetic and would mask an accidental narrowing here.
            body = ptx[signature.end():ptx.index("\n}", signature.end())]
            ops = set(re.findall(r"\b(add|mul|fma)(?:\.rn)?\.f64\b", body))
            if ("fma" not in ops and not {"add", "mul"} <= ops) or re.search(r"\.f32\b", body):
                raise RuntimeError(f"{name}.{entry} expected a double-precision contraction")
    missing = set(plan["launch_abi"]) - found
    if missing:
        raise RuntimeError(f"{name} missing PTX entries {sorted(missing)}")
    if name == "TorchMatmul" and "BroadcastMatmulDouble" not in found:
        raise RuntimeError("TorchMatmul missing FP64 broadcast kernel")


def verify(compiler, clang, toolkit, arch, sdk, directory, name, source):
    cu = directory / f"{name}.cu"
    flags = (["--specialize", "Convert<System.Half,float>", "--specialize", "Convert<float,int>"]
             if name == "GpuMixed" else [])
    with cu.open("wb") as output:
        subprocess.run([compiler, "gpu", "emit", source, "--backend", "nvidia", *flags],
                       check=True, stdout=output)
    common = [clang, "-std=c++17", f"--cuda-path={toolkit}", f"--cuda-gpu-arch={arch}",
              "-O2", "-Werror", cu]
    ptx = cu.with_suffix(".ptx")
    subprocess.run([*common, "--cuda-device-only", "-S", "-o", ptx], check=True)
    # On macOS the cross-compiler otherwise uses the host OS SDK version as
    # the CUDA version. Pass the toolkit version explicitly in that case.
    sdk_flags = ["-Xclang", f"-target-sdk-version={sdk}"] if sdk else []
    subprocess.run([*common, "--cuda-host-only", *sdk_flags, "-c", "-o", cu.with_suffix(".o")],
                   check=True)
    text = ptx.read_text(encoding="utf-8")
    entries = text.count(".visible .entry ")
    expected = cu.read_text(encoding="utf-8").count('extern "C" int gpu_launch_')
    if not entries or entries != expected:
        raise RuntimeError(f"{name} has {entries} PTX entries for {expected} launchers")
    verify_parameters(compiler, source, flags, name, text)
    if name == "GpuGridSync":
        if "cudaLaunchCooperativeKernel(" not in cu.read_text():
            raise RuntimeError("Missing cooperative runtime launch")
        if int(re.match(r"sm_(\d+)", arch).group(1)) >= 70:
            for instruction in ("atom.add.release.gpu", "ld.acquire.gpu", "barrier.sync"):
                if text.count(instruction) < 2:
                    raise RuntimeError(f"Missing cooperative synchronization: {instruction}")
    if name == "GpuLaunch":
        widths = re.findall(r"^\s*\.param\s+\.u(\d+)\b", text, re.MULTILINE)
        if widths != ["64", "8", "8", "16", "32", "64", "16"]:
            raise RuntimeError(f"Unexpected parameter widths: {widths}")
    checks = {
        "GpuConditional": [r"call(?:\.uni)?\s+cudaGraphSetConditional", r"\.param \.b64 cudaGraphSetConditional_param_0",
                           r"\.param \.b32 cudaGraphSetConditional_param_1"],
        "GpuSymbols": [r"\.const\s+\.align 4 \.b8 csxx_data0\[256\]", r"ld\.const\.",
                       r"\.global\s+\.align 4 \.b8 csxx_data2\[256\]", r"st\.global\."],
        "GpuTextures": [r"tex\.1d\.v4\.s32\.s32", r"tex\.level\.2d\.", r"sust\.b\.2d\.",
                        r"suld\.b\.2d\.b32\.clamp", r"suld\.b\.2d\.b32\.zero"],
        "TextureOps": [r"tex\.3d\.", r"tex\.level\.a2d\.", r"tex\.a1d\.",
                       r"sust\.b\.a1d\.", r"suld\.b\.a2d\.", r"sust\.b\.3d\."],
        "GpuCollectives": [r"bar\.red", r"shfl\.sync", r"vote\.sync", r"bar\.warp\.sync"],
        "GpuPrecision": [r"cvt\.rn\.f16\.f32", r"cvt\.f32\.f16"],
        "GpuMixed": [r"cvt\.f32\.f16", r"cvt\.rzi\.s32\.f32"],
        "GpuDescriptors": [r"cvt\.f32\.f16", r"\.param\s+\.u64"],
        "GpuReduction": [r"bar\.sync", r"(atom|red)\."],
        "GpuAtomics": [r"(atom|red)\.[^\s]*shared", r"atom\.[^\s]*cas\.",
                       r"(membar|fence)\."],
        "GpuAtomicScatter": [r"(?:atom|red)\.[^\s]*add\.f32", r"(?:atom|red)\.[^\s]*min\.s32",
                             r"(?:atom|red)\.[^\s]*max\.s32"],
        "GpuGridAtomics": [r"atom\.[^\s]*cas\.", r"atom\.[^\s]*add\.f32"],
        "TorchMatmul": [r"bar\.sync", r"\.shared\s"],
        "GpuMatmul": [r"shfl\.sync\.bfly", r"bar\.sync", r"\.shared\s", r"fma\.rn\.f32"],
        "Binary64": [r"add(?:\.rn)?\.f64", r"mul(?:\.rn)?\.f64", r"div\.rn\.f64"],
        "Fused": [r"fma\.rn\.f32"],
        "Math": [r"\.f64\b"],
    }
    if name == "IntegerOps":
        checks[name] = [r"prmt\.b32", r"fns\.b32"]
        checks[name] += [rf"{op}\.b{width}" for op in ("brev", "clz", "popc") for width in (32, 64)]
        checks[name] += [rf"shf\.{direction}\.{mode}\.b32" for direction in "lr" for mode in ("wrap", "clamp")]
        checks[name] += [rf"mul\.hi\.{sign}{width}" for sign in "su" for width in (32, 64)]
        target = int(re.match(r"sm_(\d+)", arch).group(1))
        if target >= 61:
            checks[name] += [rf"{op}\.{sign}32\.{sign}32" for op in ("dp2a\\.lo", "dp2a\\.hi", "dp4a")
                             for sign in "su"]
        elif re.search(r"dp(4a|2a)\.", text):
            raise RuntimeError(f"{arch} cannot execute packed dot instructions")
    if name == "GpuCollectives":
        target = int(re.match(r"sm_(\d+)", arch).group(1))
        if target >= 70:
            checks[name] += [rf"match\.{kind}\.sync\.b{width}" for kind in ("any", "all")
                             for width in (32, 64)]
        elif re.search(r"match\.(any|all)\.sync", text):
            raise RuntimeError(f"{arch} cannot execute warp match instructions")
        if target >= 80:
            checks[name] += [rf"redux\.sync\.{op}\.{ty}32" for op, ty in (
                ("add", "[su]"), ("min", "s"), ("max", "s"), ("min", "u"),
                ("max", "u"), ("and", "b"), ("or", "b"), ("xor", "b"))]
        elif "redux.sync." in text:
            raise RuntimeError(f"{arch} cannot execute warp reduction instructions")
    if name in ("GpuMatmul", "TorchMatmul"):
        # Clang emits PTX on a CPU-only host. ptxas or an on-device launch
        # remains necessary to validate final assembly and execution.
        target = int(re.match(r"sm_(\d+)", arch).group(1))
        for kind in ("f16", "bf16"):
            opcode = f"mma.sync.aligned.m16n8k16.row.col.f32.{kind}.{kind}.f32"
            if (opcode in text) != (target >= 80):
                raise RuntimeError(f"Unexpected {opcode} selection on {arch}")
    for pattern in checks.get(name, ()):
        if not re.search(pattern, text):
            raise RuntimeError(f"{name} is missing PTX pattern {pattern}")
    print(f"{name}  {entries} entries, host launcher compiled")
    return entries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--cuda-path", type=Path, required=True)
    parser.add_argument("--clang", default="clang++")
    parser.add_argument("--arch", default="sm_80")
    parser.add_argument("--sdk-version", help="Override CUDA SDK version for host-only compilation")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-ptx-") as tmp:
        directory = Path(tmp)
        inputs = [(name, ROOT / "examples" / name) for name in EXAMPLES]
        inputs.append(("Math", math_probe(directory)))
        inputs.append(("IntegerOps", ROOT / "tests/gpu/IntegerOps.csxx"))
        inputs.append(("TileHelpers", ROOT / "tests/gpu/TileHelpers.csxx"))
        inputs.append(("TileUniform", ROOT / "tests/gpu/TileUniform.csxx"))
        inputs.append(("TileReal", ROOT / "tests/gpu/TileReal.csxx"))
        inputs.append(("DoubleBits", ROOT / "tests/gpu/DoubleBits.csxx"))
        inputs.append(("DoubleCasts", ROOT / "tests/gpu/DoubleCasts.csxx"))
        inputs.append(("SoftDouble", ROOT / "tests/gpu/SoftDouble.csxx"))
        inputs.append(("Binary64", ROOT / "tests/gpu/Binary64.csxx"))
        inputs.append(("TextureOps", ROOT / "tests/gpu/TextureOps.csxx"))
        inputs.append(("AivMath", ROOT / "tests/gpu/AivMath.csxx"))
        inputs.append(("Fused", ROOT / "tests/gpu/Fused.csxx"))
        inputs.append(("GammaScalar", ROOT / "tests/gpu/GammaScalar.csxx"))
        count = sum(verify(args.compiler.resolve(), args.clang, args.cuda_path.resolve(), args.arch,
                           args.sdk_version, directory, name, source) for name, source in inputs)
        print(f"{count} PTX entries verified for {args.arch}. No hardware execution.")


if __name__ == "__main__":
    main()
