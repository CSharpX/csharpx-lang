"""Compare whole-process times for identical trial division, including startup and stdout."""
from pathlib import Path
from statistics import median
import os
import platform
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
ROUNDS = 20
EXE = ".exe" if os.name == "nt" else ""


def run(*cmd):
    subprocess.run(cmd, cwd=ROOT, check=True)


def sample(program):
    start = time.perf_counter_ns()
    result = subprocess.run([program], cwd=ROOT, capture_output=True, check=True)
    elapsed = (time.perf_counter_ns() - start) / 1_000_000
    if result.stdout != b"78498\n" or result.stderr:
        raise ValueError(f"incorrect result from {program}: {result}")
    return elapsed


def main():
    print(platform.system(), platform.release(), platform.machine(), flush=True)
    run("rustc", "-Vv")
    run(os.environ.get("CSXX_CLANG", "clang"), "--version")
    run("cargo", "build", "--release", "--locked")
    run(ROOT / f"target/release/csxx{EXE}", "build", "--release", "examples/Primes")
    with tempfile.TemporaryDirectory() as temp:
        rust = Path(temp) / f"primes{EXE}"
        run("rustc", "--edition=2024", "-C", "opt-level=2", "benchmarks/primes.rs", "-o", rust)
        binaries = [ROOT / f"examples/Primes/bin/Release/Primes{EXE}", rust]
        timings = {exe: [] for exe in binaries}
        for exe in binaries:
            for _ in range(3):
                sample(exe)
        for _ in range(ROUNDS):
            for exe in binaries:
                timings[exe].append(sample(exe))
            binaries.reverse()

        print(f"{ROUNDS} runs each, alternating order, output verified (78498)")
        for name, (exe, values) in zip(["CSharpX", "Rust"], timings.items()):
            print(f"{name}: median {median(values):.2f} ms, "
                  f"range {min(values):.2f}–{max(values):.2f} ms, {exe.stat().st_size} bytes")


if __name__ == "__main__":
    main()
