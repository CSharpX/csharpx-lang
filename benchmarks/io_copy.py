"""Verified Release stream copies and a separate small-copy latency probe."""

import argparse
import hashlib
import json
from math import ceil
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
from tempfile import TemporaryDirectory

import log_ab
from transfers import digest
import workload

SOURCE = Path(__file__).with_name("io-copy")
MIB = 1024 * 1024
MODES = ("sync", "whole", "memory")
BUFFERS = (4096, 16384, 65536, 262144, MIB)


def fixtures(folder, lengths):
    """Different deterministic bytes for each file, including on block boundaries."""
    folder.mkdir()
    records = {}
    for name, n in lengths.items():
        path = folder / name
        with path.open("wb") as f:
            for offset in range(0, n, MIB):
                seed = f"csxx-io-v1/{name}/{offset}".encode()
                f.write(hashlib.shake_256(seed).digest(min(MIB, n - offset)))
        records[name] = dict(size=n, sha256=digest(path))
    return records


def verify(folder, inputs):
    for name, spec in inputs.items():
        output = folder / (name + ".out")
        if output.stat().st_size != spec["size"] or digest(output) != spec["sha256"]:
            raise ValueError(f"Incomplete copy or SHA-256 mismatch for {output}")
        output.unlink()


def expected(inputs, mode, capacity):
    sizes = [record["size"] for name, record in inputs.items() if name != "tiny"]
    # Count explicit file jobs including the final EOF read. The streams are
    # opened and closed synchronously. The probe's one extra job is separate.
    jobs = {"sync": 0, "whole": len(sizes),
            "memory": sum(2 * ceil(size / capacity) + 1 for size in sizes)}[mode]
    return f"{len(sizes)} {sum(sizes)} {jobs}\n".encode(), jobs


def orders(rounds):
    for turn in range(rounds):
        start = turn % len(MODES)
        order = MODES[start:] + MODES[:start]
        yield order[::-1] if turn // len(MODES) % 2 else order


def timing(values):
    values = sorted(values)
    return dict(count=len(values), median_ns=median(values) if values else None,
                p95_ns=values[ceil(0.95 * len(values)) - 1] if len(values) >= 20 else None)


def stages(profile, jobs):
    events = [r["io"] for r in profile["events"] if r["type"] == "heap" and r.get("io")]
    if len(events) != jobs:
        raise ValueError(f"Expected timing data for {jobs} transfers, found {len(events)}")
    groups = {}
    for event in events:
        a, b, c, d = (event[k] for k in ("submitted_ns", "started_ns", "completed_ns", "resumed_ns"))
        if event["canceled_in_queue"] or not a <= b <= c or (d is not None and d < c):
            raise ValueError(f"Inconsistent transfer event: {event}")
        group = groups.setdefault(event["kind"], dict(queue=[], worker=[], resume=[]))
        group["queue"].append(b - a)
        group["worker"].append(c - b)
        if d is not None:
            group["resume"].append(d - c)
    return {kind: {stage: timing(values) for stage, values in phases.items()}
            for kind, phases in groups.items()}


def benchmark(app, env, root, opts, capacity, case, sizes, report):
    folder = root / f"{case}-{capacity}"
    inputs = fixtures(folder, sizes)
    key = folder.name
    report["inputs"][key] = inputs
    rows = []
    for turn, order in enumerate(orders(opts.rounds + opts.warmups), -opts.warmups):
        for position, mode in enumerate(order):
            output, jobs = expected(inputs, mode, capacity)
            args = [str(folder), mode, str(capacity), str(len(inputs))]
            stats = workload.sample(app, "workload", folder / "0", [output], env, args, cpu=True)
            verify(folder, inputs)
            rows.append(dict(case=key, mode=mode, round=turn, position=position,
                             phase="warmup" if turn < 0 else "measured",
                             files=len(inputs), file_jobs=jobs, **stats))
    report["samples"].extend(rows)
    summaries = report["summary"][key] = {}
    for mode in MODES:
        measured = [r for r in rows if r["mode"] == mode and r["phase"] == "measured"]
        ms = median(r["elapsed_ns"] for r in measured) / 1e6
        rss = [r["peak_rss_bytes"] for r in measured]
        summaries[mode] = dict(median_ms=ms, file_jobs=measured[0]["file_jobs"],
                               median_mib_s=sum(sizes.values()) * 1000 / MIB / ms,
                               median_cpu_s=median(r["user_cpu_s"] + r["system_cpu_s"]
                                                   for r in measured),
                               median_peak_rss_bytes=median(rss) if all(rss) else None)
        print(key, mode, f"{ms:.3f} ms, {measured[0]['file_jobs']} file jobs")
    if case == "many":
        profiles = report["many_file_profiles"][key] = {}
        for mode in MODES:
            output, jobs = expected(inputs, mode, capacity)
            path = folder / f"{mode}.json"
            args = [str(folder), mode, str(capacity), str(len(inputs))]
            # Profile separately. Each submitted operation in this workload
            # creates a job heap, in addition to the entry heap.
            workload.sample(app, "workload", folder / "0", [output],
                            dict(env, CSXX_GC_PROFILE=str(path)), args)
            verify(folder, inputs)
            profile = json.loads(path.read_text())
            pool = profile["byte_pool"]
            rentals = len(inputs) if mode == "memory" else 0
            if (profile["heap_count"] != jobs + 1 or pool["rent_count"] != rentals
                    or pool["return_count"] != rentals):
                raise ValueError(f"Unexpected {mode} job count or unbalanced rentals: {profile['heap_count']}, {pool}")
            profiles[mode] = {item: profile[item] for item in ("heap_count", "totals", "byte_pool")}
            profiles[mode]["io"] = stages(profile, jobs)
    shutil.rmtree(folder)


def probe(app, env, root, opts, capacity, report):
    """Measure pair arrival through small transfer completion with one file worker."""
    folder = root / f"pair-{capacity}"
    inputs = fixtures(folder, {"0": MIB + 1, "tiny": 4096})
    report["inputs"][folder.name] = inputs
    rows = []
    for turn, order in enumerate(orders(opts.probes)):
        for position, mode in enumerate(order):
            result = subprocess.run([app, folder, mode, str(capacity), "1", "probe"],
                                    env=env, capture_output=True, check=True, timeout=30)
            output, jobs = expected(inputs, mode, capacity)
            first, _, second = result.stdout.partition(b"\n")
            if (first + b"\n" != output or not second.rstrip().isdigit()
                    or int(second) <= 0 or result.stderr):
                raise ValueError(f"Unexpected probe output: {result!r}")
            verify(folder, inputs)
            rows.append(dict(case=folder.name, mode=mode, round=turn, position=position,
                             files=2, file_jobs=jobs + 1, latency_ns=int(second)))
    report["probes"].extend(rows)
    relevant = report["summary"][folder.name] = {}
    for mode in MODES:
        relevant[mode] = timing(r["latency_ns"] for r in rows if r["mode"] == mode)
    shutil.rmtree(folder)


def run(root, opts):
    compiler = log_ab.compiler_path(opts.compiler)
    env = dict(workload.environment(), CSXX_WORKERS="1", CSXX_FILE_WORKERS="1",
               CSXX_MAX_JOBS="65536")
    project = root / "app"
    shutil.copytree(SOURCE, project, ignore=shutil.ignore_patterns("bin", "obj"))
    subprocess.run([compiler, "build", project, "--release"], env=env, check=True, timeout=120)
    app = project / "bin/Release/IoCopy"
    report = dict(schema=1, case="io-copy-v1", host=log_ab.host(), smoke=opts.smoke,
                  compiler=log_ab.version(compiler, "--version"),
                  clang=log_ab.version(env.get("CSXX_CLANG", "clang"), "--version"),
                  compiler_sha256=log_ab.digest(compiler), binary_sha256=log_ab.digest(app),
                  source_sha256={f.name: log_ab.digest(f) for f in SOURCE.iterdir() if f.is_file()},
                  workers=1, file_workers=1, flags=["--release"], rounds=opts.rounds,
                  warmups=opts.warmups, probes_per_mode=opts.probes,
                  timing="Whole fresh process, warm cache, synchronous close, no fsync.",
                  latency="Pair start to tiny CopyToAsync completion, before close, nearest-rank p95.",
                  inputs={}, samples=[], probes=[], many_file_profiles={}, summary={})
    for capacity in ((4096,) if opts.smoke else BUFFERS):
        cases = {
            "large": {"0": opts.mib * MIB},
            "minus": {"0": capacity - 1},
            "plus": {"0": capacity + 1},
            "many": {str(i): (i * 4099) % 32768 for i in range(opts.files)},
        }
        for case, sizes in cases.items():
            benchmark(app, env, root, opts, capacity, case, sizes, report)
        probe(app, env, root, opts, capacity, report)
    report["verified"] = True
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", default="csxx")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--mib", type=int, default=8)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--warmups", type=int, default=1)
    parser.add_argument("--files", type=int, default=32)
    parser.add_argument("--probes", type=int, default=20)
    parser.add_argument("--smoke", action="store_true", help="small correctness check for CI")
    args = parser.parse_args()
    if platform.system() not in ("Linux", "Darwin"):
        parser.error("the wait4 and monotonic clock harness requires Linux or macOS")
    if args.smoke:
        args.mib, args.rounds, args.warmups, args.files, args.probes = 1, 1, 0, 4, 1
    if not (1 <= args.mib <= 256 and 1 <= args.rounds <= 60 and 0 <= args.warmups <= 10
            and 2 <= args.files <= 256 and 1 <= args.probes <= 1000):
        parser.error("use 1..256 MiB, 1..60 rounds, 0..10 warmups, 2..256 files and 1..1000 probes")
    with TemporaryDirectory(prefix="csxx io ") as folder:
        report = run(Path(folder), args)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with args.output.open("x", encoding="utf-8") as f:
        json.dump(report, f, indent=2)
        f.write("\n")


if __name__ == "__main__":
    main()
