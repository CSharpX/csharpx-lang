"""Verify and compare the unchanged log source and two buffered variants."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import random
import shutil
from statistics import median
import subprocess
import tempfile

import workload

ROOT = Path(__file__).resolve().parents[1]
BASE = "c182ada4455d6b950dae1bc3f29a233a1f1bfd1e"
# Frozen input and complete sorted output for the original v1 workload.
FIXTURES = {
    2048: ("574bda78e9cd3ab70c7fa331ea790923c006ff4e1aaa523718d35ec430fc26c9",
           "16380ce506523c4d69c49cb4b9bcea76fc646053f7443419c05360d18a014f2b"),
    100000: ("6055fcddd152b58cb0d4a12e589289aa72785dd80aede6314a38fff5f42d4767",
             "1c9c2570fbe7c4edbd363f1ad33335c54461012facfb458534f16b1a98c090a0"),
    1000000: ("fb1a76bfec1bf3e6e99d073ebbecfa59d05bb908488bee01586164b09c093d75",
              "4d18c7062b4ff99a9ef2674647605db0c2e5494541806049b3ce19275cf98876"),
}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def compiler_path(name):
    return Path(shutil.which(name) or name).resolve(strict=True)


def version(*args):
    return subprocess.check_output(args, text=True, timeout=20).splitlines()[0]


def host():
    info = dict(os=platform.platform(), arch=platform.machine(), cpu=None, ram_bytes=None)
    if platform.system() == "Darwin":
        try:
            info["cpu"] = version("sysctl", "-n", "machdep.cpu.brand_string")
            info["ram_bytes"] = int(version("sysctl", "-n", "hw.memsize"))
        except (OSError, subprocess.CalledProcessError) as error:
            info["metadata_error"] = str(error)
    elif Path("/proc/cpuinfo").exists():
        info["cpu"] = next((line.split(":", 1)[1].strip()
                            for line in Path("/proc/cpuinfo").read_text().splitlines()
                            if line.startswith("model name")), None)
        info["ram_bytes"] = os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE")
    return info


def compile_program(root, name, compiler, env):
    source = "workload-block" if name == "block" else "workload"
    folder = root / name
    folder.mkdir()
    path = folder / "Program.csxx"
    shutil.copyfile(ROOT / "benchmarks" / source / path.name, path)
    build = dict(env, CSXX_SPLIT_VIEWS="0" if name == "eager" else "1")
    subprocess.run([compiler, "build", path.name, "--release"], cwd=folder,
                   check=True, env=build, timeout=120)
    exe = folder / "bin/Release/Program"
    ir = folder / "obj/Release/Program.ll"
    if name in ("original", "eager"):
        optimized = "call ptr @csxx_split_view(" in ir.read_text()
        if optimized != (name == "original"):
            raise ValueError("Expected a compiler supporting CSXX_SPLIT_VIEWS and the v1 source")
    return exe, dict(compiler=version(compiler, "--version"), compiler_sha256=digest(compiler),
                     source_sha256=digest(path), ir_sha256=digest(ir), binary_sha256=digest(exe),
                     binary_bytes=exe.stat().st_size, split_views=build["CSXX_SPLIT_VIEWS"],
                     command=["csxx", "build", path.name, "--release"])


def profile(root, key, exe, args, data, expected, env, rows):
    result = {}
    for mode in ("empty", "workload"):
        path = root / f"{key}-{mode}.json"
        workload.sample(exe, mode, data, expected, dict(env, CSXX_GC_PROFILE=str(path)), args)
        profile = json.loads(path.read_text())
        totals = profile["totals"]
        if (totals["fresh_bytes"] + totals["reused_bytes"] != totals["allocated_bytes"]
                or totals["transferred_in"] != totals["transferred_out"]
                or totals["reclaimed_bytes"] + totals["disposed_bytes"] != totals["allocated_bytes"]):
            raise ValueError(f"Allocation balance failed for {key}/{mode}")
        result[mode] = profile
    result["allocated_bytes_per_row"] = result["workload"]["totals"]["allocated_bytes"] / rows
    return result


def paired(first, second):
    # Resample complete paired rounds. Positive means lower elapsed time.
    ratios = [1 - b / a for a, b in zip(first, second)]
    r = random.Random(0xC519)
    bootstrap = sorted(median(r.choices(ratios, k=len(ratios))) for _ in range(2000))
    return dict(median=median(ratios), ci95=[bootstrap[49], bootstrap[1949]])


def measure(opts, root):
    env = workload.environment()
    env.pop("CSXX_SPLIT_VIEWS", None)
    data = root / "log.tsv"
    info, expected = workload.generate(data, opts.rows)
    if opts.rows in FIXTURES and (info["sha256"], info["sorted_output_sha256"]) != FIXTURES[opts.rows]:
        raise ValueError("The frozen v1 input or output changed")
    compiler = compiler_path(opts.compiler)
    binaries, builds, profiles = {}, {}, {}
    args = {"block": [str(data), str(opts.block_size)],
            "copy": [str(data), str(opts.block_size), "--copy-route"]}
    for name in (["baseline"] if opts.baseline else []) + ["eager", "original", "block"]:
        tool = compiler_path(opts.baseline) if name == "baseline" else compiler
        binaries[name], builds[name] = compile_program(root, name, tool, env)
        if name == "baseline" and builds[name]["compiler"] != "csxx 0.18.0-alpha.1":
            raise ValueError("Use a 0.18.0-alpha.1 baseline or omit --baseline")
    binaries["copy"] = binaries["block"]
    binaries["repeat"] = binaries["original"]
    runs, timings, summaries = [], {}, {}
    names = list(binaries)
    for phase, count in [("warmup", opts.warmups), ("measured", opts.rounds)]:
        for i in range(count):
            offset = (i // 2) % len(names)
            order = names[offset:] + names[:offset]
            if i % 2:
                order.reverse()
            for position, key in enumerate(order):
                sample = workload.sample(binaries[key], "workload", data, expected, env,
                                         args.get(key, ()))
                runs.append(dict(phase=phase, variant=key, round=i + 1, position=position + 1,
                                 exit_code=0, verified=True,
                                 output_sha256=info["sorted_output_sha256"], **sample))
    for key, exe in binaries.items():
        allocation = None
        if key not in ("baseline", "repeat"):
            profiles[key] = profile(root, key, exe, args.get(key, ()), data, expected, env, opts.rows)
            allocation = profiles[key]["allocated_bytes_per_row"]
        series = [r for r in runs if r["variant"] == key and r["phase"] == "measured"]
        elapsed = timings[key] = [r["elapsed_ns"] for r in series]
        peaks = [r["peak_rss_bytes"] for r in series]
        summaries[key] = dict(elapsed_ms=median(elapsed) / 1e6,
                              rows_per_second=median(opts.rows * 1e9 / t for t in elapsed),
                              peak_rss_bytes=median(peaks) if all(peaks) else None,
                              allocated_bytes_per_row=allocation)
        print(key, summaries[key])
    comparisons = {f"{a}_to_{b}": paired(timings[a], timings[b])
                   for a, b in [("original", "repeat"), ("eager", "original"),
                                ("copy", "block"), ("original", "block"), ("baseline", "original")]
                   if a in timings}
    return dict(schema_version=1, status="verified", verified=True, case="log-v1",
                reference_commit=BASE, host=host(), input=info, input_sha256=info["sha256"],
                rows=opts.rows, rounds=opts.rounds, warmups=opts.warmups, builds=builds,
                block_size=opts.block_size, clang=version(env.get("CSXX_CLANG", "clang"), "--version"),
                python=platform.python_version(), timing="whole process, regular file, warm cache",
                allocation="Separate profiled run, includes headers and fixed costs. "
                           "No profiling for the optional 0.18 baseline or duplicate A/A run.",
                baseline_status="verified" if opts.baseline else "not measured",
                samples=runs, medians=summaries, profiles=profiles, paired_elapsed_reduction=comparisons)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", default="csxx")
    parser.add_argument("--baseline", help="optional 0.18 preview compiler")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--rows", default=100000, type=int)
    parser.add_argument("--rounds", default=12, type=int)
    parser.add_argument("--warmups", default=3, type=int)
    parser.add_argument("--block-size", default=16384, type=int)
    opts = parser.parse_args()
    if platform.system() not in ("Darwin", "Linux"):
        parser.error("whole-process measurement requires wait4 on macOS or Linux")
    if min(opts.rows, opts.rounds, opts.warmups) <= 0 or not 1 <= opts.block_size <= 1048576:
        parser.error("use positive counts and a block size in 1..1048576")
    with tempfile.TemporaryDirectory(prefix="CSharpX log ") as folder:
        report = measure(opts, Path(folder))
    opts.output.parent.mkdir(parents=True, exist_ok=True)
    opts.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
