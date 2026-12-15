"""Measure main-heap GC while retaining objects across short native task calls."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
from statistics import median
import subprocess
from tempfile import TemporaryDirectory
from time import perf_counter_ns


SOURCE = """using System;
using System.Threading.Tasks;

int jobs = int.Parse(args[0]);
var live = new Entry[int.Parse(args[1])];
for (int i = 0; i < live.Length; i++)
    live[i] = new Entry(i + 1);

long sum = 0;
for (int i = 0; i < jobs; i++)
{
    int input = live[i % live.Length].Value;
    int value = await Work.Calculate(input);
    if (value != 3 * input + 17) return 1;
    sum += value;
}

// All entries must stay reachable, including those never passed to a task.
for (int i = 0; i < live.Length; i++)
    if (live[i].Value != i + 1) return 2;
Console.WriteLine(sum);
return 0;

sealed class Entry
{
    public int Value { get; }
    public Entry(int value) { Value = value; }
}

static class Work
{
    public static async Task<int> Calculate(int input) => 3 * input + 17;
}
"""
STATS = re.compile(r"CSharpX GC: collections=(\d+) reclaimed_bytes=(\d+) "
                   r"peak_bytes=(\d+) heap_bytes=(\d+)\n")
METRICS = ("elapsed_ns", "jobs_per_second", "collections", "reclaimed_bytes",
           "peak_bytes", "heap_bytes")


def measure(binary, env, args, expected):
    command = [binary, str(args.jobs), str(args.entries)]
    start = perf_counter_ns()
    run = subprocess.run(command, env=env, capture_output=True, text=True, timeout=90)
    elapsed = perf_counter_ns() - start
    stats = STATS.fullmatch(run.stderr)
    if run.returncode or not stats or run.stdout != f"{expected}\n":
        raise SystemExit(f"Unexpected task or GC result: {run!r}")
    collections, reclaimed, peak, live = map(int, stats.groups())
    if not 0 < live <= peak:
        raise SystemExit(f"Inconsistent GC counters: {run.stderr!r}")
    return dict(elapsed_ns=elapsed, jobs_per_second=args.jobs * 1e9 / elapsed,
                collections=collections, reclaimed_bytes=reclaimed, peak_bytes=peak,
                heap_bytes=live)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--jobs", type=int, default=4096)
    parser.add_argument("--entries", type=int, default=8192)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if not 1 <= args.entries <= 65536 or not 1 <= args.jobs <= 65536:
        parser.error("choose 1..65536 entries and jobs")
    if not 2 <= args.rounds <= 100 or args.rounds % 2:
        parser.error("choose an even number of rounds from 2 to 100")

    expected = sum(3 * (i % args.entries + 1) + 17 for i in range(args.jobs))
    env = dict(os.environ, CSXX_WORKERS="1", CSXX_GC_STRESS="0", CSXX_GC_STATS="1",
               CSXX_MAX_JOBS="65536")
    clang = subprocess.check_output([env.get("CSXX_CLANG", "clang"), "--version"],
                                    text=True, timeout=15).splitlines()[0]
    settings = dict(platform=platform.platform(), clang=clang, jobs=args.jobs,
                    entries=args.entries, checksum=expected, workers=1,
                    warmups=1, rounds=args.rounds, profile="Release",
                    source_sha256=hashlib.sha256(SOURCE.encode()).hexdigest(),
                    timing="Whole process including startup, validation and exit",
                    memory="Managed main heap only, excluding native storage and worker heaps")
    binaries, versions, samples = {}, {}, []
    with TemporaryDirectory(prefix="csxx-task-gc-") as directory:
        for name, compiler in [("baseline", args.baseline), ("current", args.compiler)]:
            compiler = compiler.resolve()
            versions[name] = subprocess.check_output(
                [compiler, "--version"], text=True, timeout=15).strip()
            folder = Path(directory) / name
            folder.mkdir()
            program = folder / "TaskGc.csxx"
            program.write_bytes(SOURCE.encode())
            subprocess.run([compiler, "build", program, "--release"], cwd=folder,
                           check=True, timeout=120)
            binary = "TaskGc.exe" if os.name == "nt" else "TaskGc"
            binaries[name] = folder / "bin" / "Release" / binary

        # Round zero warms each binary. Reverse execution order on each round.
        for turn in range(args.rounds + 1):
            for name in reversed(binaries) if turn % 2 else binaries:
                sample = measure(binaries[name], env, args, expected)
                if turn:
                    samples.append(dict(round=turn, variant=name, **sample))

    print(f"{args.jobs:,} sequential awaits, {args.entries:,} retained entries, "
          f"one worker, medians of {args.rounds} whole-process runs")
    medians = {}
    for name in binaries:
        runs = [row for row in samples if row["variant"] == name]
        stats = {key: median(row[key] for row in runs) for key in METRICS}
        medians[name] = stats
        print(f"{name} {versions[name]} {stats['elapsed_ns'] / 1e6:.3f} ms, "
              f"{stats['jobs_per_second']:,.0f} jobs/s, "
              f"{stats['collections']:,g} main collections, "
              f"{stats['peak_bytes']:,.0f} main managed peak bytes")
    if args.output:
        report = dict(settings=settings, versions=versions, medians=medians, runs=samples)
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
