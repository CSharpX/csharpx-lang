"""Compare the cost of regrouping already observed tasks in two native SDKs."""

import argparse
import json
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
from tempfile import TemporaryDirectory
from time import perf_counter_ns


SOURCE = """using System;
using System.Threading.Tasks;

int iterations = int.Parse(args[0]);
var inputs = new Task<int>[8];
for (int i = 0; i < inputs.Length; i++)
{
    int n = i + 1;
    inputs[i] = Task.Run(() => n);
    if (await inputs[i] != n) return 1;
}

long total = 0;
for (int i = 0; i < iterations; i++)
{
    var first = await Task.WhenAny(inputs);
    if (first != inputs[0]) return 2;
    total += await first;
    foreach (int n in await Task.WhenAll(inputs)) total += n;
}
Console.WriteLine(total);
return 0;
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--iterations", type=int, default=100000)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if not 1 <= args.iterations <= 1000000 or not 1 <= args.rounds <= 100:
        parser.error("use 1..1000000 iterations and 1..100 rounds")
    env = dict(os.environ, CSXX_WORKERS="1", CSXX_GC_STRESS="0", CSXX_GC_STATS="0")
    binaries = {}
    report = dict(platform=platform.platform(), iterations=args.iterations, rounds=args.rounds,
                  warmups=2, workers=1, versions={}, samples_ns={})
    with TemporaryDirectory(prefix="csxx-groups-") as temp:
        for name, compiler in [("baseline", args.baseline), ("current", args.compiler)]:
            compiler = compiler.resolve()
            folder = Path(temp) / name
            folder.mkdir()
            src = folder / "Groups.csxx"
            src.write_text(SOURCE, encoding="utf-8")
            report["versions"][name] = subprocess.check_output(
                [compiler, "--version"], text=True).strip()
            subprocess.run([compiler, "build", src, "--release"], check=True, env=env, timeout=120)
            binaries[name] = folder / "bin" / "Release" / ("Groups.exe" if os.name == "nt" else "Groups")
            report["samples_ns"][name] = []

        for turn in range(-report["warmups"], args.rounds):
            for name in list(binaries)[::-1 if turn % 2 else 1]:
                start = perf_counter_ns()
                p = subprocess.run([binaries[name], str(args.iterations)], env=env, check=True,
                                   capture_output=True, timeout=60, text=True)
                elapsed = perf_counter_ns() - start
                if p.stderr or p.stdout != f"{37 * args.iterations}\n":
                    raise SystemExit(f"{name} incorrect output: {p.stdout!r} {p.stderr!r}")
                if turn >= 0:
                    report["samples_ns"][name].append(elapsed)
    for name, samples in report["samples_ns"].items():
        print(f'{name} {report["versions"][name]} median {median(samples) / 1e6:.3f} ms')
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
