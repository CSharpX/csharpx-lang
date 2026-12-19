"""Compare fixed and adaptive GC budgets on eight independent allocation jobs."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
from tempfile import TemporaryDirectory
from time import perf_counter_ns


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_COMPILER = ROOT / "target/release" / ("csxx.exe" if os.name == "nt" else "csxx")
JOBS = 8
MAX_BUDGET = 1 << 20
MIN_BUDGET = 1 << 16
SOURCE = """using System;
using System.Threading.Tasks;

int count = int.Parse(args[0]);
var jobs = new Task<int>[8];
for (int i = 0; i < jobs.Length; i++) jobs[i] = Work.Run(i, count);
var results = await Task.WhenAll(jobs);
foreach (int value in results) Console.WriteLine(value);

static class Work
{
    public static async Task<int> Run(int seed, int count)
    {
        int sum = 0;
        for (int i = 0; i < count; i++)
        {
            var packet = new byte[256];
            packet[0] = (byte)(i & 255);
            packet[255] = (byte)seed;
            if (packet[1 + (i & 127)] != 0) throw new Exception("dirty packet");
            sum += packet[0] + packet[255];
        }
        return sum;
    }
}
"""


def check(condition, message):
    if not condition:
        raise ValueError(message)


def expected_output(count):
    blocks, rest = divmod(count, 256)
    base = blocks * sum(range(256)) + sum(range(rest))
    return "".join(f"{base + seed * count}\n" for seed in range(JOBS))


def inspect_profile(data, target_us, iterations):
    check(data["schema"] == 1 and data["heap_count"] == JOBS + 1, "Expected main and eight task heaps")
    heaps = {}
    events = [[] for _ in range(JOBS + 1)]
    for event in data["events"]:
        heap = event["heap_id"]
        check(0 <= heap <= JOBS and heap not in heaps, "Unexpected heap ID or event after heap disposal")
        if event["type"] == "collection":
            events[heap].append(event)
        else:
            check(event["type"] == "heap", "Unknown profile event")
            heaps[heap] = event
    check(len(heaps) == len(events), "Missing final heap records")
    for key, total in data["totals"].items():
        check(total == sum(h[key] for h in heaps.values()), f"Heap totals disagree for {key}")
    check(data["totals"]["transferred_in"] == data["totals"]["transferred_out"], "Unbalanced transfers")

    target = target_us * 1000
    pauses = []
    cuts = raises = 0
    minimum = MAX_BUDGET
    for index, samples in enumerate(events):
        heap = heaps[index]
        if index:
            check(heap["alloc_count"] >= iterations and samples, "Missing array allocations or task collections")
        check(heap["collections"] == len(samples), "Missing collection events")
        check(heap["allocated_bytes"] + heap["transferred_in"] ==
              heap["reclaimed_bytes"] + heap["disposed_bytes"] + heap["transferred_out"],
              "Unbalanced managed bytes")
        for key in ("pause_ns", "reclaimed_bytes", "safepoint_wait_ns", "roots_scanned"):
            check(heap[key] == sum(s[key] for s in samples), f"Collection totals disagree for {key}")
        budget = MAX_BUDGET
        for sample in samples:
            pause = sample["pause_ns"]
            pauses.append(pause)
            if not target:
                check("next_budget_bytes" not in sample and "next_threshold_bytes" not in sample,
                      "Feedback enabled in control")
                continue
            prior = budget
            if pause > target:
                budget = max(MIN_BUDGET, budget // 2)
            elif 0 < pause < target // 2:
                budget = min(MAX_BUDGET, budget * 2)
            live = sample["live_after_gc"]
            check(sample.get("next_budget_bytes") == budget and
                  sample.get("next_threshold_bytes") == live + max(live, budget),
                  f"Unexpected feedback in heap {index}. Use a compiler with GC pause targets.")
            cuts += budget < prior
            raises += budget > prior
            minimum = min(minimum, budget)
    pauses.sort()
    return dict(collections=len(pauses), collections_by_heap=list(map(len, events)),
                budget_decreases=cuts, budget_increases=raises, minimum_budget_bytes=minimum,
                p99_ns=pauses[(99 * len(pauses) - 1) // 100], max_ns=pauses[-1],
                allocated_bytes=data["totals"]["allocated_bytes"], total_pause_ns=sum(pauses))


def measure(compiler, iterations, rounds, target_us):
    settings = dict(CSXX_WORKERS=str(JOBS), CSXX_MAX_JOBS="64", CSXX_PARALLEL_START="1", CSXX_GC_STRESS="0")
    env = {k: v for k, v in os.environ.items() if not k.startswith("CSXX_GC_")}
    env.update(settings)
    expected = expected_output(iterations)
    version = subprocess.check_output([compiler, "--version"], text=True, timeout=15).strip()
    flags = ["--release", "--no-cache"]
    arms = dict(control=dict(target_us=0, elapsed_ns=[]), adaptive=dict(target_us=target_us, elapsed_ns=[]))
    with TemporaryDirectory(prefix="csxx-pause-") as tmp:
        root = Path(tmp)
        source = root / "Packets.csxx"
        source.write_bytes(SOURCE.encode())
        subprocess.run([compiler, "build", source, *flags], cwd=root, env=env, check=True, timeout=120)
        exe = root / "bin/Release" / ("Packets.exe" if os.name == "nt" else "Packets")

        def run(arm, profile=None):
            config = dict(env, CSXX_GC_TARGET_US=str(arm["target_us"]))
            if profile:
                config.update(CSXX_GC_PROFILE=str(profile), CSXX_GC_PROFILE_MODE="events")
            start = perf_counter_ns()
            result = subprocess.run([exe, str(iterations)], cwd=root, env=config, capture_output=True,
                                    text=True, timeout=120, check=True)
            elapsed = perf_counter_ns() - start
            check(result.stdout == expected and not result.stderr, f"Unexpected workload output {result!r}")
            return elapsed

        for arm in arms.values():
            run(arm)
        for turn in range(rounds):
            for name in reversed(arms) if turn % 2 else arms:
                arm = arms[name]
                arm["elapsed_ns"].append(run(arm))
        # Keep event formatting, file I/O and the profiling lock out of timed processes.
        for name, arm in arms.items():
            path = root / f"{name}.json"
            run(arm, path)
            arm["profile"] = json.loads(path.read_bytes())
            arm["gc"] = inspect_profile(arm["profile"], arm["target_us"], iterations)
            arm["median_ns"] = median(arm["elapsed_ns"])
            arm["arrays_per_second"] = JOBS * iterations * 1e9 / arm["median_ns"]
        check(arms["control"]["gc"]["allocated_bytes"] == arms["adaptive"]["gc"]["allocated_bytes"],
              "Different logical allocations between arms")
        ratio = arms["adaptive"]["arrays_per_second"] / arms["control"]["arrays_per_second"]
        return dict(schema=1, platform=platform.platform(), compiler=version, flags=flags,
                    compiler_sha256=sha256(compiler.read_bytes()).hexdigest(), source_sha256=sha256(SOURCE.encode()).hexdigest(),
                    binary_sha256=sha256(exe.read_bytes()).hexdigest(), environment=settings, stdout=expected,
                    iterations_per_job=iterations, jobs=JOBS, rounds=rounds, warmups_per_arm=1,
                    throughput_change_percent=(ratio - 1) * 100, arms=arms)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=DEFAULT_COMPILER)
    parser.add_argument("--target-us", type=int, default=50)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--iterations", type=int, default=131072, help="Arrays per job")
    parser.add_argument("--smoke", action="store_true", help="Use two rounds and 8192 arrays per job")
    parser.add_argument("--output", type=Path, help="New JSON file including raw event profiles")
    args = parser.parse_args()
    if args.smoke:
        args.rounds, args.iterations = 2, 8192
    if not 1 <= args.target_us <= 1000000 or not 8192 <= args.iterations <= 1048576:
        parser.error("Use a target of 1..1000000 microseconds and 8192..1048576 arrays per job")
    if not 2 <= args.rounds <= 100 or args.rounds % 2:
        parser.error("Choose an even number of rounds from 2 to 100")
    if args.output and args.output.exists():
        parser.error("Choose a new output path")
    report = measure(args.compiler.resolve(strict=True), args.iterations, args.rounds, args.target_us)
    for name, arm in report["arms"].items():
        gc = arm["gc"]
        print(f'{name} {arm["target_us"]} us, {gc["collections"]} collections, '
              f'{gc["budget_decreases"]} budget cuts, {gc["budget_increases"]} increases, '
              f'P99 {gc["p99_ns"] / 1000:.3f} us, max {gc["max_ns"] / 1000:.3f} us, '
              f'{arm["arrays_per_second"]:,.0f} arrays/s')
    print(f'Unprofiled throughput change {report["throughput_change_percent"]:+.2f}%. '
          'Pauses come from separate instrumented processes.')
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        with args.output.open("x", encoding="utf-8") as stream:
            json.dump(report, stream, allow_nan=False, indent=2)
            stream.write("\n")


if __name__ == "__main__":
    main()
