"""Compare three bounded handoff policies with the same FIFO workload."""

import argparse
import itertools
import json
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
from tempfile import TemporaryDirectory
from time import perf_counter_ns


ROOT = Path(__file__).resolve().parents[1]
EXE = ".exe" if os.name == "nt" else ""
PROGRAM = """using System;
using System.Threading.Tasks;
using {namespace};

int count = int.Parse(args[0]);
int capacity = int.Parse(args[1]);
var q = {create};
var producer = Task.Run(async () => {{
    for (int n = 1; n <= count; n++)
    {{
        {write}
    }}
    {close}
}});
var consumer = Task.Run(async () => {{
    long total = 0;
    for (int n = 1; n <= count; n++)
    {{
        int next;
        {read}
        if (next != n) throw new Exception("Invalid delivery order.");
        total += next;
    }}
    return total;
}});
await Task.WhenAll(producer, consumer);
Console.WriteLine(await consumer);
"""

# These variants compare the cost of timer-based retries, an asynchronous
# operation per item, and notifications only when a Try operation fails.
VARIANTS = {
    "Polling": dict(namespace="System.Collections.Concurrent",
                    create="new BlockingCollection<int>(capacity)",
                    write="while (!q.TryAdd(n)) await Task.Delay(1);",
                    read="while (!q.TryTake(out next)) await Task.Delay(1);",
                    close="q.CompleteAdding();"),
    "Channel": dict(namespace="System.Threading.Channels",
                    create="Channel.CreateBounded<int>(capacity)",
                    write="await q.Writer.WriteAsync(n);",
                    read="next = await q.Reader.ReadAsync();",
                    close="q.Writer.Complete();"),
    "Notify": dict(namespace="System.Threading.Channels",
                   create="Channel.CreateBounded<int>(capacity)",
                   write="while (!q.Writer.TryWrite(n)) await q.Writer.WaitToWriteAsync();",
                   read="while (!q.Reader.TryRead(out next)) await q.Reader.WaitToReadAsync();",
                   close="q.Writer.Complete();"),
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release" / f"csxx{EXE}")
    parser.add_argument("--workers", type=int, default=1)
    parser.add_argument("--items", type=int, default=4096)
    parser.add_argument("--capacity", type=int, default=64)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if not 1 <= args.workers <= 128 or not 1 <= args.items <= 1_000_000:
        parser.error("Expected 1..128 workers and 1..1000000 items")
    if not 1 <= args.capacity <= 1_000_000 or not 1 <= args.rounds <= 60:
        parser.error("Expected 1..1000000 slots and 1..60 measured rounds")
    compiler = args.compiler.resolve()
    env = dict(os.environ, CSXX_WORKERS=str(args.workers), CSXX_GC_STRESS="0",
               CSXX_GC_STATS="0", CSXX_MAX_JOBS="65536")
    expected = str(args.items * (args.items + 1) // 2).encode()
    samples = []
    data = {
        "platform": platform.platform(),
        "compiler": subprocess.check_output([compiler, "--version"], text=True).strip(),
        "clang": subprocess.check_output([env.get("CSXX_CLANG", "clang"), "--version"],
                                         text=True).splitlines()[0],
        "workers": args.workers,
        "items": args.items,
        "capacity": args.capacity,
        "warmups": 1,
        "rounds": args.rounds,
        "samples": samples,
    }
    with TemporaryDirectory(prefix="csxx-channels-") as tmp:
        directory = Path(tmp)
        for name, arguments in VARIANTS.items():
            source = directory / f"{name}.csxx"
            source.write_text(PROGRAM.format(**arguments), encoding="utf-8")
            subprocess.run([compiler, "build", source, "--release"], cwd=directory, check=True,
                           env=env, timeout=120)
        orders = list(itertools.permutations(VARIANTS))
        for turn in range(args.rounds + 1):
            for name in orders[(turn - 1) % len(orders)]:
                program = directory / "bin/Release" / f"{name}{EXE}"
                command = [program, str(args.items), str(args.capacity)]
                start = perf_counter_ns()
                run = subprocess.run(command, cwd=directory, capture_output=True,
                                     env=env, timeout=120)
                elapsed = perf_counter_ns() - start
                if run.returncode or run.stderr or run.stdout.strip() != expected:
                    raise SystemExit(f"Invalid {name} run at round {turn}: {run}")
                samples.append(dict(round=turn, variant=name, elapsed_ns=elapsed))
    print(f"{args.items} items, {args.capacity} slots, {args.workers} workers, "
          f"{args.rounds} rounds including startup and exit")
    for name in VARIANTS:
        times = [s["elapsed_ns"] for s in samples if s["variant"] == name and s["round"]]
        print(f"{name:8} {median(times) / 1e6:8.3f} ms median, "
              f"range {min(times) / 1e6:.3f} to {max(times) / 1e6:.3f} ms")
    if args.output:
        args.output.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
