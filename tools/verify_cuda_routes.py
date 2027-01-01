#!/usr/bin/env python3
"""Compile the same public CUDA Runtime call sites on every CSharpX host backend.

The report describes generated static routes. No driver is loaded or called.
Use --cuda-include to also pin the imported inventory to the CUDA 12.6 C AST.
"""

import argparse
import collections
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from verify_cuda_bindings import SYNTHESIZED, THREAD_ALIASES, clang_api, source_runtime
from verify_cuda_layout import ROOT

BACKENDS = {
    "nvidia": "CSXX_NVIDIA",
    "cpu": "CSXX_CPU",
    "ascend": "CSXX_ASCEND",
    "ascend-a2": "CSXX_ASCEND;CSXX_ASCEND_A2",
    "ascend-a3": "CSXX_ASCEND;CSXX_ASCEND_A2",
}
# Only these four CUDA header names are always redirected to v2. The
# remaining v2 functions are distinct declarations in the public header.
REDIRECTS = {name + "_v2": name for name in (
    "cudaGetDeviceProperties", "cudaStreamGetCaptureInfo",
    "cudaSignalExternalSemaphoresAsync", "cudaWaitExternalSemaphoresAsync",
)}
BODIES = re.compile(r'^define internal [^\n]* @csxx\.(\d+)\([^\n]*\{(.*?)^\}', re.M | re.S)
MARKER = re.compile(r'store i32 (7\d{8}), ptr %slot\d+')
EDGE = re.compile(r'\bcall [^\n@]*@csxx\.(\d+)\(')
CSTR = re.compile(r'^@csxx\.cstr\.(\d+) = .*?c"(.*)\\00"$', re.M)
FFI = re.compile(r'@csxx_ffi_resolve\(ptr @csxx\.ffi\.slot\.\d+, ptr @csxx\.cstr\.(\d+), ptr @csxx\.cstr\.(\d+)\)')
BASE = 700_000_000
KERNEL = """static unsafe class Kernels {
    public static readonly int Seed;
    public static void Apply(int* output) {
        if (threadIdx.x == 0) output[0] = Seed;
    }
}
"""


def require(condition, message):
    if not condition:
        raise ValueError(message)


def inventory(args, temp):
    imports = source_runtime(temp, "unused")
    exports = set(imports) | SYNTHESIZED
    if args.cuda_include:
        _, api = clang_api(args.clang, args.cuda_include)
        require(set(api) == exports, f"CUDA 12.6 export mismatch {sorted(set(api) ^ exports)}")
    names = {REDIRECTS.get(k, k): k for k in exports}
    require(len(names) == len(exports) == 303 and len(imports) == 296, "unexpected CUDA inventory")
    return names


def invoke(compiler, *args):
    return subprocess.check_output([compiler, *args], text=True, timeout=180)


def configure(compiler, host, device, backend):
    # Reuse the actual generated host bindings including callback and symbol
    # resolution. emit-ir operates on the same sources as gpu check.
    defines = BACKENDS[backend] + ";CSXX_GPU_HOST;CSXX_GPU_SYMBOLS"
    (host / "Probe.csxxproj").write_text(
        '<Project Sdk="CSharpX.Sdk"><PropertyGroup><DefineConstants>' + defines +
        '</DefineConstants></PropertyGroup></Project>\n')
    (host / "Bindings.csxx").write_text(invoke(compiler, "gpu", "bindings", device, "--backend", backend))


def declarations(compiler, host, names):
    def spelling(typ):
        return typ.replace("System.IntPtr", "nint").replace("System.UIntPtr", "nuint")

    result = {}
    sources = {}
    for item in json.loads(invoke(compiler, "symbols", host)):
        if (item["kind"] != "method" or item["owner"] != "Cuda" or not item["public"]
                or item["instance"] or item["name"] not in names):
            continue
        key = (item["name"], spelling(item["type"]), tuple(spelling(p["type"]) for p in item["params"]))
        require(key not in result, f"duplicate public method {key}")
        path = Path(item["file"])
        if path not in sources:
            sources[path] = path.read_text().splitlines()
        require(item["name"] in sources[path][item["line"] - 1], f"stale source link {key}")
        result[key] = f"{path.name}#L{item['line']}"
    missing = set(names) - {k[0] for k in result}
    require(not missing, f"missing public methods {sorted(missing)}")
    return result


def probe_source(methods):
    # Emit one real, statically typed public call per overload. Identify
    # its unoptimized IR by a local marker independent of function order.
    lines = ["using System;", 'Console.WriteLine("CUDA routes");', "static class CudaRoutes", "{"]
    for i, (name, result, params) in enumerate(methods):
        decl = ", ".join(f"{t} p{j}" for j, t in enumerate(params))
        args = ", ".join((t.split()[0] + " " if t.startswith(("out ", "ref ", "in ")) else "") +
                         f"p{j}" for j, t in enumerate(params))
        lines.append(f"    public static {result} Route{i}({decl}) "
                     f"{{ int marker = {BASE+i}; return Cuda.{name}({args}); }}")
    return "\n".join(lines + ["}", ""])


def analyze(ir, methods, locations):
    bodies = dict(BODIES.findall(ir))
    codes = dict(CSTR.findall(ir))
    probes = [(int(m) - BASE, f) for f, text in bodies.items() for m in MARKER.findall(text)]
    require(len(probes) == len(methods) and sorted(n for n, _ in probes) == list(range(len(methods))),
            "IR markers missing or duplicated, check unoptimized code generation")
    edges = {f: EDGE.findall(text) for f, text in bodies.items()}
    imports = {f: {(codes[a], codes[b]) for a, b in FFI.findall(text)} for f, text in bodies.items()}
    require(sum(len(FFI.findall(t)) for t in bodies.values()) == ir.count("call ptr @csxx_ffi_resolve("),
            "unparsed native import in generated IR")
    result = collections.defaultdict(list)
    for n, probe in sorted(probes):
        key = methods[n]
        name, ret, params = key
        require(len(edges[probe]) + len(imports[probe]) == 1, f"unexpected call site {key}")
        entry = edges[probe][0] if edges[probe] else probe
        returns = re.findall(r'\bret i32 (\S+)', bodies[entry])
        # A literal 801 on every direct return is a conservative lower
        # bound. A helper result, phi or parameter check stays unclassified.
        unsupported = ret == "int" and bool(returns) and set(returns) == {"801"}
        seen, pending, native = set(), [probe], set()
        while pending:
            f = pending.pop()
            if f in seen:
                continue
            seen.add(f)
            pending.extend(edges[f])
            native.update(imports[f])
        cuda = sorted({s for lib, s in native if lib == "cudart"})
        acl = sorted({s for lib, s in native if lib == "ascendcl"})
        result[name].append({
            "method": f"{ret} {name}({', '.join(params)})",
            "location": locations[key],
            "always_801": unsupported,
            "cudart": cuda,
            "ascendcl": acl,
            "other": sorted({s for lib, s in native if lib not in {"cudart", "ascendcl"}}),
        })
    return dict(sorted(result.items()))


def inspect(compiler, temp, names):
    host, device = temp / "Host", temp / "Device"
    host.mkdir()
    device.mkdir()
    # Active APIs may move between partial classes. Collect all host
    # modules, including the portable implementations inactive on NVIDIA.
    for path in sorted((ROOT / "runtime" / "gpu").glob("*.csxx")):
        shutil.copyfile(path, host / path.name)
    (device / "Kernels.csxx").write_text(KERNEL)
    (host / "Program.csxx").write_text('using System; Console.WriteLine("CUDA");\n')
    configure(compiler, host, device, "nvidia")
    methods = sorted(declarations(compiler, host, names))
    source = probe_source(methods)
    for project in (host, device):
        (project / "Program.csxx").write_text(source)
    results = {}
    for backend in BACKENDS:
        configure(compiler, host, device, backend)
        locations = declarations(compiler, host, names)
        mismatch = sorted(set(methods) ^ set(locations))
        require(not mismatch, f"{backend} signature mismatch {mismatch}")
        invoke(compiler, "gpu", "check", device, "--backend", backend)
        report = analyze(invoke(compiler, "emit-ir", host), methods, locations)
        for name, overloads in report.items():
            exports = {s for r in overloads for s in r["cudart"]}
            if backend == "nvidia" and name != "cudaCreateChannelDesc":
                expected = names[THREAD_ALIASES.get(name, name)]
                require(expected in exports, f"{name} does not reach {expected} on NVIDIA")
            if backend != "nvidia":
                require(not exports, f"unexpected CUDA dependency in {backend} {name}")
            if not backend.startswith("ascend"):
                require(not any(r["ascendcl"] for r in overloads),
                        f"unexpected Ascend dependency in {backend} {name}")
        results[backend] = report
        blocked = sum(all(r["always_801"] for r in rows) for rows in report.values())
        print(f"{backend}: {len(report)} public names, {len(methods)} calls, "
              f"{blocked} names with only literal 801 returns", file=sys.stderr)
    return results


LABELS = ("CUDA", "ACL", "Local", "Some 801", "801")


def label(rows):
    if all(x["always_801"] for x in rows):
        return "801"
    if any(x["always_801"] for x in rows):
        return "Some 801"
    if any(x["cudart"] for x in rows):
        return "CUDA"
    if any(x["ascendcl"] for x in rows):
        return "ACL"
    return "Local"


def check_ascend_audit(path, results):
    # Match human-reviewed explanations to the compiler's active declaration,
    # including source locations. Wrapper and conditional failures are separate.
    links = re.findall(r"^\| \d+ \| `(cuda\w+)` \| \[[^\]]+\]\(\.\./runtime/gpu/([^)]*)\) \| ",
                       path.read_text(), re.M)
    require(len(links) == len(dict(links)), f"duplicate function in {path}")
    for backend, report in results.items():
        if backend.startswith("ascend"):
            expected = {(name, rows[0]["location"]) for name, rows in report.items() if label(rows) == "801"}
            diff = expected.symmetric_difference(links)
            require(not diff, f"{backend}: stale literal 801 inventory in {path}: {sorted(diff)}")
    print(f"{path}: verified {len(links)} direct 801 names and links on all Ascend targets", file=sys.stderr)


def markdown(results):
    first = results["nvidia"]
    count = sum(len(rows) for rows in first.values())
    lines = [
        "# CUDA Runtime 12.6 compilation and call paths",
        "",
        f"Each target checks the same CSharpX program with {len(first)} public function names and {count} calls that supply all arguments.",
        "[verify_cuda_routes.py](../tools/verify_cuda_routes.py) generates calls from the compiler symbol table,",
        "runs `gpu check` and inspects unoptimized host LLVM IR. It loads no driver and runs no device code.",
        "",
        "| Target | CUDA | ACL | Local | Some 801 | 801 |",
        "|---|---:|---:|---:|---:|---:|",
    ]
    for backend, methods in results.items():
        counts = collections.Counter(label(rows) for rows in methods.values())
        lines.append("| " + backend + " | " + " | ".join(str(counts[k]) for k in LABELS) + " |")
    lines.extend([
        "",
        "- **801** means every i32 return in every overload directly returns the constant `cudaErrorNotSupported`.",
        "  **Some 801** means only a subset of overloads meet that test. These two categories take precedence.",
        "  This check can miss failures in helpers, branches, argument validation, indirect calls and runtime checks.",
        "- **CUDA** and **ACL** indicate that at least one overload reaches a `cudart` or `ascendcl` import in the static call graph.",
        "  For NVIDIA, the check also compares direct and redirected exports and six legacy thread aliases.",
        "  An Ascend path may only reach a memory or stream helper. The import does not establish native operator support.",
        "- **Local** means neither import was found. This includes generated host bindings, software implementations and other error paths.",
        "  These columns cannot measure functional coverage. Correctness, errors, asynchronous behavior, concurrency and performance require execution.",
        "- Each cell links to the first matching declaration on that target. Use `--json` for all overloads, locations and reachable imports.",
        "",
        "```sh",
        'python3 tools/verify_cuda_routes.py target/debug/csxx --cuda-include "$CUDA_HOME/include" --check docs/gpu-cuda-routes.md',
        "python3 tools/verify_cuda_routes.py target/debug/csxx --json > target/cuda-routes.json",
        "```",
        "",
        "| Function | Overloads | " + " | ".join(BACKENDS) + " |",
        "|---|---:|" + "---|" * len(BACKENDS),
    ])
    for name, overloads in first.items():
        values = []
        for methods in results.values():
            rows = methods[name]
            values.append(f"[{label(rows)}](../runtime/gpu/{rows[0]['location']})")
        lines.append(f"| `{name}` | {len(overloads)} | " + " | ".join(values) + " |")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--cuda-include", type=Path)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--check-ascend-audit", type=Path, help="Check the annotated list of direct Ascend failures")
    output = parser.add_mutually_exclusive_group()
    output.add_argument("--json", action="store_true")
    output.add_argument("--check", type=Path)
    output.add_argument("--write", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-cuda-routes-") as temp:
        work = Path(temp)
        routes = inspect(args.compiler.resolve(), work, inventory(args, work))
    if args.check_ascend_audit:
        check_ascend_audit(args.check_ascend_audit, routes)
    text = markdown(routes)
    if args.check:
        if args.check.read_text() != text:
            raise SystemExit(f"stale report {args.check}, regenerate with --write")
    elif args.write:
        args.write.write_text(text)
    elif args.json:
        print(json.dumps(routes, indent=2))
    else:
        sys.stdout.write(text)


if __name__ == "__main__":
    main()
