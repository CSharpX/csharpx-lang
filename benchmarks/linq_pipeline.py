"""Compare immediate array LINQ, fusion disabled and a checked hand loop on Linux or macOS."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
from statistics import median
import struct
import subprocess
import tempfile

import log_ab
import workload


SOURCE = Path(__file__).resolve().parent / "linq-pipeline"
PATTERNS = {"empty": 0, "none": 0, "all": 1, "sparse": 2, "mixed": 3}
MARKER = "; csxx.linq.array.sum"


def reference(case, length, passes):
    """Use unbounded Python arithmetic. Each pass increments one surviving projection by two."""
    n = 0 if case == "empty" else length
    pattern = PATTERNS[case]
    numbers = []
    for i in range(n):
        magnitude = (53 * i + 17) % 127 + 1
        keep = (case == "all" or (case == "sparse" and i % 97 == 0)
                or (case == "mixed" and (47 * i + 5) % 101 < 51))
        numbers.append(magnitude if keep else 1 - magnitude)
    packed = struct.pack(f"<{n}i", *numbers)
    checksum = sum(i * x for i, x in enumerate(numbers, 1))
    total = 2 * sum(x for x in numbers if x > 0)
    result = 0
    for epoch in range(passes):
        if n and numbers[epoch % n] > 0:
            total += 2
        if total > 2**31 - 1:
            raise ValueError("The fixture must stay below Int32 overflow")
        result += (epoch + 1) * total
    return dict(args=[str(n), str(pattern), str(passes)], values=n, passes=passes,
                accepted_per_pass=sum(x > 0 for x in numbers),
                initial_i32le_sha256=hashlib.sha256(packed).hexdigest(),
                expected=f"{checksum} {result}\n")


def summarize_ir(path):
    ir = path.read_text(encoding="utf-8")
    return dict(bytes=path.stat().st_size, sha256=log_ab.digest(path),
                markers=sum(line.strip() == MARKER for line in ir.splitlines()),
                functions=len(re.findall(r"^define ", ir, re.M)),
                branches=len(re.findall(r"^\s*br i1 ", ir, re.M)),
                object_calls=len(re.findall(r"\bcall\b[^\n]*@csxx_object\(", ir)),
                array_calls=len(re.findall(r"\bcall\b[^\n]*@csxx_array\(", ir)))


def build(root, key, compiler, env, ir_dir):
    folder = root / key
    folder.mkdir()
    kernel = "Loop.csxx" if key == "manual" else "Query.csxx"
    shutil.copyfile(SOURCE / "Program.csxx", folder / "Program.csxx")
    shutil.copyfile(SOURCE / kernel, folder / "Kernel.csxx")
    manifest = folder / "Pipeline.csxxproj"
    manifest.write_text('<Project Sdk="CSharpX.Sdk" />\n')
    compiler = log_ab.compiler_path(compiler)
    flags = dict(env, CSXX_LINQ_FUSION="0") if key == "unfused" else env
    subprocess.run([compiler, "build", ".", "--release"], cwd=folder, env=flags, check=True, timeout=120)
    exe = folder / "bin/Release/Pipeline"
    ir = folder / "obj/Release/Pipeline.ll"
    printed = subprocess.check_output([compiler, "emit-ir", "."], cwd=folder, env=flags, timeout=120)
    if printed != ir.read_bytes():
        raise ValueError(f"{key} emitted IR differs from the Release input")
    optimized = folder / "optimized.ll"
    subprocess.run([env.get("CSXX_CLANG", "clang"), "-x", "ir", "-Wno-override-module", "-O2",
                    "-S", "-emit-llvm", ir.relative_to(folder), "-o", optimized],
                   cwd=folder, env=flags, timeout=120, check=True)
    if ir_dir:
        shutil.copyfile(ir, ir_dir / f"{key}.ll")
        shutil.copyfile(optimized, ir_dir / f"{key}.O2.ll")
    return exe, dict(compiler=log_ab.version(compiler, "--version"), compiler_sha256=log_ab.digest(compiler),
                     kernel=kernel, fusion=flags.get("CSXX_LINQ_FUSION", "default"),
                     ir=summarize_ir(ir), optimized_ir=summarize_ir(optimized),
                     binary_sha256=log_ab.digest(exe), binary_bytes=exe.stat().st_size)


def observe(exe, fixture, env):
    # The workload takes no stdin. Pass an empty input stream to the shared wait4 harness.
    return workload.sample(exe, "workload", Path(os.devnull), [fixture["expected"].encode()],
                           env, fixture["args"], cpu=True)


def profile(root, key, exe, fixture, env):
    path = root / f"{key}.json"
    observe(exe, fixture, dict(env, CSXX_GC_PROFILE=str(path)))
    report = json.loads(path.read_bytes())
    totals = report["totals"]
    if (report["heap_count"] != 1 or totals["fresh_bytes"] + totals["reused_bytes"] != totals["allocated_bytes"]
            or totals["reclaimed_bytes"] + totals["disposed_bytes"] != totals["allocated_bytes"]):
        raise ValueError(f"Allocation accounting failed for {key}")
    return totals


def order(keys, i):
    offset = i // 2 % len(keys)
    rotated = keys[offset:] + keys[:offset]
    return rotated[::-1] if i % 2 else rotated


def compare(root, case, fixture, binaries, env, opts):
    samples = []
    for phase, count in (("warmup", opts.warmups), ("measured", opts.rounds)):
        for i in range(count):
            for position, key in enumerate(order(list(binaries), i)):
                run = observe(binaries[key], fixture, env)
                samples.append(dict(phase=phase, round=i + 1, position=position + 1, variant=key, **run))
    timings, medians, profiles = {}, {}, {}
    volume = fixture["values"] * fixture["passes"]
    for key, exe in binaries.items():
        rows = [r for r in samples if r["phase"] == "measured" and r["variant"] == key]
        timings[key] = elapsed = [r["elapsed_ns"] for r in rows]
        peaks = [r["peak_rss_bytes"] for r in rows]
        medians[key] = dict(elapsed_ms=median(elapsed) / 1e6,
                            ns_per_input=median(elapsed) / volume if volume else None,
                            peak_rss_bytes=median(peaks) if all(peaks) else None)
        profiles[key] = profile(root, f"{case}-{key}", exe, fixture, env)
        print(f"{case:6} {key:8} {medians[key]['elapsed_ms']:8.3f} ms  "
              f"{profiles[key]['alloc_count']:5} allocations")
    if opts.require_fusion and profiles["current"]["alloc_count"] >= profiles["unfused"]["alloc_count"]:
        raise ValueError(f"Fusion did not lower allocation count on {case}")
    pairs = {f"{k}_to_current": log_ab.paired(v, timings["current"])
             for k, v in timings.items() if k != "current"} if opts.rounds >= 6 else {}
    return dict(input=fixture, samples=samples, medians=medians, profiles=profiles,
                paired_elapsed_reduction=pairs)


def measure(root, opts):
    env = {k: v for k, v in os.environ.items() if not k.startswith("CSXX_") or k == "CSXX_CLANG"}
    binaries, builds = {}, {}
    if opts.ir_dir:
        opts.ir_dir.mkdir(parents=True, exist_ok=False)
    keys = (["baseline"] if opts.baseline else []) + ["unfused", "current", "manual"]
    for key in keys:
        compiler = opts.baseline if key == "baseline" else opts.compiler
        binaries[key], builds[key] = build(root, key, compiler, env, opts.ir_dir)
    markers = {k: b["ir"]["markers"] for k, b in builds.items()}
    if markers["unfused"] or markers["manual"] or (opts.require_fusion and markers["current"] != 1):
        raise ValueError(f"Unexpected fusion markers {markers}")
    cases = {name: compare(root, name, reference(name, opts.length, opts.passes), binaries, env, opts)
             for name in PATTERNS}
    return dict(case="linq-array-v1", schema_version=1, verified=True,
                host=log_ab.host(), python=platform.python_version(),
                clang=log_ab.version(env.get("CSXX_CLANG", "clang"), "--version"),
                flags=["--release"], smoke=opts.smoke, warmups=opts.warmups, rounds=opts.rounds,
                source_sha256={p.name: log_ab.digest(p) for p in sorted(SOURCE.glob("*.csxx"))},
                runner_sha256=log_ab.digest(Path(__file__)), builds=builds, cases=cases,
                timing="Whole process including startup, input generation, all passes, output and exit.",
                allocation="Separate single-process profile per case and variant. No fixed cost subtraction.",
                ir="Static module counts before and after Clang -O2. These include cold and exception paths.")


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", default="csxx")
    parser.add_argument("--baseline", help="optional older compiler with the same query source")
    parser.add_argument("--smoke", action="store_true", help="use tiny fixtures and one measured round")
    parser.add_argument("--require-fusion", action="store_true",
                        help="require a single fused query and fewer managed allocations than fusion disabled")
    parser.add_argument("--length", type=int, default=131072)
    parser.add_argument("--passes", type=int, default=24)
    parser.add_argument("--warmups", type=int, default=2)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--ir-dir", type=Path, help="new directory for unoptimized and optimized IR files")
    parser.add_argument("--output", type=Path, required=True)
    opts = parser.parse_args(argv)
    if platform.system() not in ("Linux", "Darwin"):
        parser.error("whole-process wait4 measurements require Linux or macOS")
    if not (1 <= opts.length <= 1_000_000 and 1 <= opts.passes <= 128
            and 0 <= opts.warmups <= 100 and 1 <= opts.rounds <= 100):
        parser.error("use 1..1000000 values, 1..128 passes, 0..100 warmups and 1..100 rounds")
    if opts.smoke:
        opts.length, opts.passes, opts.warmups, opts.rounds = 257, 3, 1, 1
    for path in (opts.output, opts.ir_dir):
        if path and (path.exists() or path.is_symlink()):
            parser.error(f"choose a new path for {path}")
    return opts


def main():
    opts = arguments()
    with tempfile.TemporaryDirectory(prefix="CSharpX array query ") as tmp:
        report = measure(Path(tmp), opts)
    opts.output.parent.mkdir(parents=True, exist_ok=True)
    with opts.output.open("x", encoding="utf-8") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
