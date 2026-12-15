"""Compare native LINQ lookups over identical high-cardinality inputs."""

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
EXE = ".exe" if os.name == "nt" else ""


def build(directory, name, compiler):
    project = directory / name
    project.mkdir()
    shutil.copyfile(ROOT / "benchmarks/linq/Program.csxx", project / "Program.csxx")
    compiler = compiler.resolve()
    if not compiler.is_file():
        raise SystemExit(f"Missing {name} compiler {compiler}")
    version = subprocess.check_output([compiler, "--version"], text=True, timeout=30)
    print(f"{name}: {version.strip()} ({compiler})")
    subprocess.run([compiler, "build", "Program.csxx", "--release"], cwd=project,
                   stdout=subprocess.DEVNULL, check=True, timeout=90)
    return project / "bin" / "Release" / f"Program{EXE}"


def run(binary, keys, operation):
    env = dict(os.environ, CSXX_GC_STRESS="0", CSXX_GC_STATS="0")
    start = perf_counter()
    raw = subprocess.check_output([binary, str(keys), operation], env=env, timeout=120)
    elapsed = perf_counter() - start
    expected = keys * (keys - 1) // 2 + (0 if operation == "distinct" else keys * 2)
    if raw.strip() != str(expected).encode():
        raise SystemExit(f"Unexpected {operation} output {raw!r}, expected {expected}")
    return elapsed * 1000


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, help="Path to a previous csxx executable")
    parser.add_argument("--compiler", type=Path, default=ROOT / "target" / "release" / f"csxx{EXE}")
    parser.add_argument("--keys", type=int, default=8192)
    parser.add_argument("--repeats", type=int, default=7)
    args = parser.parse_args()
    if not 1 <= args.keys <= 1_000_000 or not 1 <= args.repeats <= 100:
        parser.error("Expected 1..1000000 keys and 1..100 repeats")
    with TemporaryDirectory(prefix="csxx-linq-") as directory:
        builds = {}
        if args.baseline:
            builds["baseline"] = build(Path(directory), "baseline", args.baseline)
        builds["current"] = build(Path(directory), "current", args.compiler)
        print(f"{platform.system()} {platform.machine()}, median of {args.repeats} runs "
              "including process startup and exit")
        for keys in (args.keys, args.keys * 2):
            for operation in ("distinct", "group"):
                samples = {name: [] for name in builds}
                for i in range(args.repeats + 1):
                    for name in (list(builds) if i % 2 == 0 else reversed(builds)):
                        sample = run(builds[name], keys, operation)
                        if i:  # Exclude one warmup per operation, binary and key count.
                            samples[name].append(sample)
                for name, values in samples.items():
                    print(f"{name:8} {operation:8} keys={keys} rows={keys * 2} "
                          f"{median(values):9.2f} ms")


if __name__ == "__main__":
    main()
