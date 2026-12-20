"""Compare GC feedback and task-local vector reuse in one native executable."""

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
DEFAULT_ARRAY_CACHE = 1 << 17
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


def inspect_profile(data, target_us, iterations, cache_bytes=0):
    check(data["schema"] == 1 and data["heap_count"] == JOBS + 1, "Expected main and eight task heaps")
    check(data.get("task_array_reuse_limit_bytes", 0) == cache_bytes,
          "Unexpected task array cache limit. Use a compiler with task array reuse.")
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
    peak = 0
    worker_reused = 0
    for index, samples in enumerate(events):
        heap = heaps[index]
        if index:
            check(heap["alloc_count"] >= iterations and samples, "Missing array allocations or task collections")
            worker_reused += heap["reused_bytes"]
            check((heap["reused_bytes"] > 0) == bool(cache_bytes), "Unexpected packet reuse")
            check(samples[-1].get("task_array_retained_bytes", 0) == 0, "Untrimmed worker array cache")
        check(heap["collections"] == len(samples), "Missing collection events")
        check(heap["fresh_bytes"] + heap["reused_bytes"] == heap["allocated_bytes"], "Unbalanced reuse")
        check(heap["allocated_bytes"] + heap["transferred_in"] ==
              heap["reclaimed_bytes"] + heap["disposed_bytes"] + heap["transferred_out"],
              "Unbalanced managed bytes")
        for key in ("pause_ns", "reclaimed_bytes", "safepoint_wait_ns", "roots_scanned"):
            check(heap[key] == sum(s[key] for s in samples), f"Collection totals disagree for {key}")
        ceiling = max(MIN_BUDGET, cache_bytes) if index and target and cache_bytes else MAX_BUDGET
        budget = ceiling
        for sample in samples:
            pause = sample["pause_ns"]
            pauses.append(pause)
            retained = sample.get("task_array_retained_bytes", -1 if cache_bytes else 0)
            check(0 <= retained <= (cache_bytes if index else 0), "Task array cache exceeded its budget")
            peak = max(peak, retained)
            if not target:
                check("next_budget_bytes" not in sample and "next_threshold_bytes" not in sample,
                      "Feedback enabled in control")
                continue
            prior = budget
            if pause > target:
                budget = max(MIN_BUDGET, budget // 2)
            elif 0 < pause < target // 2:
                budget = min(ceiling, budget * 2)
            live = sample["live_after_gc"]
            check(sample.get("next_budget_bytes") == budget and
                  sample.get("next_threshold_bytes") == live + max(live, budget),
                  f"Unexpected feedback in heap {index}. Use a compiler with GC pause targets.")
            cuts += budget < prior
            raises += budget > prior
            minimum = min(minimum, budget)
    check(bool(peak) == bool(cache_bytes), "No task array cache activity")
    pauses.sort()
    return dict(collections=len(pauses), collections_by_heap=list(map(len, events)),
                budget_decreases=cuts, budget_increases=raises, minimum_budget_bytes=minimum,
                p99_ns=pauses[(99 * len(pauses) - 1) // 100], max_ns=pauses[-1],
                allocated_bytes=data["totals"]["allocated_bytes"], total_pause_ns=sum(pauses),
                worker_reused_bytes=worker_reused, max_task_array_retained_bytes=peak)


def measure(compiler, iterations, rounds, target_us, cache_bytes=DEFAULT_ARRAY_CACHE):
    settings = dict(CSXX_WORKERS=str(JOBS), CSXX_MAX_JOBS="64", CSXX_PARALLEL_START="1", CSXX_GC_STRESS="0")
    env = {k: v for k, v in os.environ.items() if not k.startswith("CSXX_GC_")}
    env.update(settings)
    expected = expected_output(iterations)
    version = subprocess.check_output([compiler, "--version"], text=True, timeout=15).strip()
    flags = ["--release", "--no-cache"]

    def arm_config(target, limit):
        return dict(target_us=target, task_array_reuse_bytes=limit, elapsed_ns=[])

    arms = dict(control=arm_config(0, 0), adaptive=arm_config(target_us, 0))
    if cache_bytes:
        arms.update(cached=arm_config(0, cache_bytes), combined=arm_config(target_us, cache_bytes))
    with TemporaryDirectory(prefix="csxx-pause-") as tmp:
        root = Path(tmp)
        source = root / "Packets.csxx"
        source.write_bytes(SOURCE.encode())
        subprocess.run([compiler, "build", source, *flags], cwd=root, env=env, check=True, timeout=120)
        exe = root / "bin/Release" / ("Packets.exe" if os.name == "nt" else "Packets")

        def run(arm, profile=None):
            config = dict(env, CSXX_GC_TARGET_US=str(arm["target_us"]),
                          CSXX_GC_TASK_ARRAY_REUSE_BYTES=str(arm["task_array_reuse_bytes"]))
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
        # Reverse every second round and rotate the first arm for the next pair.
        order = []
        keys = list(arms)
        for turn in range(rounds):
            shift = (turn // 2) % len(keys)
            sequence = keys[shift:] + keys[:shift]
            if turn % 2:
                sequence.reverse()
            order.append(sequence)
            for name in sequence:
                arm = arms[name]
                arm["elapsed_ns"].append(run(arm))
        # Keep event formatting, file I/O and the profiling lock out of timed processes.
        for name, arm in arms.items():
            path = root / f"{name}.json"
            run(arm, path)
            arm["profile"] = json.loads(path.read_bytes())
            arm["gc"] = inspect_profile(arm["profile"], arm["target_us"], iterations,
                                        arm["task_array_reuse_bytes"])
            arm["median_ns"] = median(arm["elapsed_ns"])
            arm["arrays_per_second"] = JOBS * iterations * 1e9 / arm["median_ns"]
        for metric in ("allocated_bytes", "alloc_count"):
            totals = {arm["profile"]["totals"][metric] for arm in arms.values()}
            check(len(totals) == 1, f"Different logical {metric} between arms")
        comparisons = {}
        for name, arm in arms.items():
            if name == "control":
                continue
            base = arms["control"]
            comparisons[name] = dict(
                throughput_change_percent=(arm["arrays_per_second"] / base["arrays_per_second"] - 1) * 100,
                p99_change_ns=arm["gc"]["p99_ns"] - base["gc"]["p99_ns"],
                total_pause_change_ns=arm["gc"]["total_pause_ns"] - base["gc"]["total_pause_ns"])
        return dict(schema=1, platform=platform.platform(), compiler=version, flags=flags,
                    compiler_sha256=sha256(compiler.read_bytes()).hexdigest(), source_sha256=sha256(SOURCE.encode()).hexdigest(),
                    binary_sha256=sha256(exe.read_bytes()).hexdigest(), environment=settings, stdout=expected,
                    iterations_per_job=iterations, jobs=JOBS, rounds=rounds, warmups_per_arm=1,
                    throughput_change_percent=comparisons["adaptive"]["throughput_change_percent"],
                    order=order, compared_to_control=comparisons, arms=arms)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=DEFAULT_COMPILER)
    parser.add_argument("--target-us", type=int, default=50)
    parser.add_argument("--array-cache-bytes", type=int, default=DEFAULT_ARRAY_CACHE,
                        help="Worker vector cache per task, or zero for the original two arms")
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--iterations", type=int, default=131072, help="Arrays per job")
    parser.add_argument("--smoke", action="store_true", help="Use two rounds and 8192 arrays per job")
    parser.add_argument("--output", type=Path, help="New JSON file including raw event profiles")
    args = parser.parse_args()
    if args.smoke:
        args.rounds, args.iterations = 2, 8192
    if not 1 <= args.target_us <= 1000000 or not 8192 <= args.iterations <= 1048576:
        parser.error("Use a target of 1..1000000 microseconds and 8192..1048576 arrays per job")
    if args.array_cache_bytes and not MIN_BUDGET <= args.array_cache_bytes <= MAX_BUDGET:
        parser.error("Choose zero or a cache of 65536..1048576 bytes for this workload")
    if not 2 <= args.rounds <= 100 or args.rounds % 2:
        parser.error("Choose an even number of rounds from 2 to 100")
    if args.output and args.output.exists():
        parser.error("Choose a new output path")
    report = measure(args.compiler.resolve(strict=True), args.iterations, args.rounds, args.target_us,
                     args.array_cache_bytes)
    for name, arm in report["arms"].items():
        gc = arm["gc"]
        print(f'{name} {arm["target_us"]} us, {arm["task_array_reuse_bytes"]} cache bytes, '
              f'{gc["collections"]} collections, '
              f'{gc["budget_decreases"]} budget cuts, {gc["budget_increases"]} increases, '
              f'P99 {gc["p99_ns"] / 1000:.3f} us, max {gc["max_ns"] / 1000:.3f} us, '
              f'sum {gc["total_pause_ns"] / 1e6:.3f} ms, {gc["worker_reused_bytes"]:,} worker bytes reused, '
              f'{arm["arrays_per_second"]:,.0f} arrays/s')
    for name, change in report["compared_to_control"].items():
        print(f'{name} vs control throughput {change["throughput_change_percent"]:+.2f}%, '
              f'P99 {change["p99_change_ns"] / 1000:+.3f} us')
    print("Pauses come from separate instrumented processes.")
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        with args.output.open("x", encoding="utf-8") as stream:
            json.dump(report, stream, allow_nan=False, indent=2)
            stream.write("\n")


if __name__ == "__main__":
    main()
