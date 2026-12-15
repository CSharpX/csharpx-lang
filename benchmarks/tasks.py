"""Measure short native task calls with a checked checksum and TLS worker count."""

import argparse
import os
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
from tempfile import TemporaryDirectory
from time import perf_counter


ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "benchmarks" / "tasks"
EXE = ".exe" if os.name == "nt" else ""


def build(directory, name, compiler):
    project = directory / name
    project.mkdir()
    for file in ["Tasks.csxxproj", "Program.csxx", "workers.c"]:
        shutil.copyfile(SOURCE / file, project / file)
    compiler = compiler.resolve()
    if not compiler.is_file():
        raise SystemExit(f"Missing {name} compiler {compiler}. Run cargo build --release --locked.")
    print(f"{name}: {compiler}")
    subprocess.run([compiler, "build", "Tasks.csxxproj", "--release"], cwd=project,
                   stdout=subprocess.DEVNULL, check=True, timeout=90)
    return project / "bin" / "Release" / f"Tasks{EXE}"


def run(binary, jobs, width):
    env = dict(os.environ, CSXX_GC_STRESS="0", CSXX_GC_STATS="0")
    start = perf_counter()
    raw = subprocess.check_output([binary, str(jobs), str(width)], env=env, timeout=60)
    elapsed = perf_counter() - start
    total, threads = map(int, raw.split())
    expected = jobs * (3 * (jobs - 1) + 34) // 2
    if total != expected or not 1 <= threads <= jobs:
        raise SystemExit(f"Invalid {binary} result: {raw!r}, expected sum {expected}")
    return elapsed * 1000, threads


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, help="Path to a previous csxx executable")
    parser.add_argument("--compiler", type=Path, default=ROOT / "target" / "release" / f"csxx{EXE}")
    parser.add_argument("--jobs", type=int, default=4096)
    parser.add_argument("--repeats", type=int, default=7)
    args = parser.parse_args()
    if not 1 <= args.jobs <= 1000000 or not 1 <= args.repeats <= 100:
        parser.error("Expected 1..1000000 jobs and 1..100 repeats")
    with TemporaryDirectory(prefix="csxx-task-benchmark-") as directory:
        builds = {}
        if args.baseline:
            builds["baseline"] = build(Path(directory), "baseline", args.baseline)
        builds["current"] = build(Path(directory), "current", args.compiler)
        print(f"{platform.system()} {platform.machine()}, {args.jobs} jobs, median of "
              f"{args.repeats} runs including process startup and exit")
        for width in [1, 8]:
            samples = {name: [] for name in builds}
            for i in range(args.repeats + 1):
                order = list(builds) if i % 2 == 0 else reversed(builds)
                for name in order:
                    sample = run(builds[name], args.jobs, width)
                    if name == "current" and sample[1] > width:
                        raise SystemExit(f"Expected at most {width} workers, observed {sample[1]}")
                    if i:  # Exclude one warmup per binary.
                        samples[name].append(sample)
            for name, results in samples.items():
                times, threads = zip(*results)
                print(f"{name:8} batch={width} {median(times):8.2f} ms "
                      f"worker threads={min(threads)}..{max(threads)}")


if __name__ == "__main__":
    main()
