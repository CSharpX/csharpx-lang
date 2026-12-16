"""Compare two StoreApi source trees using one compiler, or replay a saved comparison."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import hashlib
import json
from math import ceil, comb
import os
from pathlib import Path
import platform
import re
import shutil
import sqlite3
from statistics import median
import subprocess
from tempfile import TemporaryDirectory

import store_api as bench
import backend_soak

ROOT = Path(__file__).resolve().parents[1]
EXE = ".exe" if os.name == "nt" else ""
VARIANTS = ("baseline", "candidate")
VERBS = ("POST", "PUT", "GET", "DELETE")
FLAGS = ("--release", "--no-cache")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inputs(rows):
    return hashlib.sha256(b"\n".join(value for row in rows for value in row[2:])).hexdigest()


def files(root):
    return {f"{name}/{path.name}": path for name in ("CSharpX.Routing", "StoreApi")
            for path in sorted((root / "examples" / name).iterdir())
            if path.suffix in (".csxx", ".csxxproj")}


def build(compiler, source, work):
    sources = {}
    for name, path in files(source).items():
        target = work / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target)
        sources[name] = digest(target)
    subprocess.run([compiler, "build", work / "StoreApi", *FLAGS],
                   cwd=work, check=True, timeout=120)
    binary = work / "StoreApi/bin/Release" / ("StoreApi" + EXE)
    return binary, dict(sources_sha256=sources, binary_sha256=digest(binary), samples=[])


def measure(pool, exe, db, rows, warm, args, profile=None):
    # Reserve a final probe so the service keeps all timed sockets open.
    budget = 4 * (len(rows) + len(warm)) + 1
    with bench.serve(exe, db, budget, args.slots, args.workers, stress=False, profile=profile) as port:
        bench.traffic(pool, port, warm, args.clients, True, 0)
        result = bench.traffic(pool, port, rows, args.clients, True, len(warm))
        with closing(bench.client(port)) as probe:
            probe.request("GET", "/health")
            response = probe.getresponse()
            bench.check(response.status, 200)
            bench.check(json.loads(response.read()), {"ok": True})
    with closing(sqlite3.connect(db)) as conn:
        bench.check(conn.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
        bench.check(conn.execute("SELECT COUNT(*) FROM notes").fetchone(), (0,))
        bench.check(conn.execute("SELECT seq FROM sqlite_sequence WHERE name='notes'").fetchone(),
                    (len(rows) + len(warm),))
    if profile is not None:
        groups = backend_soak.sqlite_groups(json.loads(profile.read_bytes()))
        bench.check(groups["read"]["calls"], len(rows) + len(warm))
        bench.check(groups["write"]["calls"], 3 * (len(rows) + len(warm)))
        return groups
    return sample(result["latency_ns"], result["elapsed_ns"], args.clients, len(rows))


def distribution(values):
    """Nearest-rank tail quantiles from exact durations, with no histogram rounding."""
    ordered = sorted(values)
    n = len(ordered)
    return dict(requests=n, p50_ms=median(ordered) / 1e6,
                p95_ms=ordered[(95 * n - 1) // 100] / 1e6,
                p99_ms=ordered[(99 * n - 1) // 100] / 1e6,
                p999_ms=ordered[(999 * n - 1) // 1000] / 1e6,
                max_ms=ordered[-1] / 1e6, over_100ms=sum(ns > 100_000_000 for ns in ordered))


def tails(groups):
    return dict(**distribution(ns for verb in VERBS for ns in groups[verb]),
                methods={verb: distribution(groups[verb]) for verb in VERBS})


def sample(groups, elapsed, clients, records):
    if type(elapsed) is not int or elapsed <= 0 or set(groups) != set(VERBS):
        raise ValueError("Missing CRUD phase or invalid elapsed time")
    for values in groups.values():
        if (not isinstance(values, list) or len(values) != records or
                any(type(ns) is not int or not 0 <= ns <= elapsed for ns in values)):
            raise ValueError("Invalid request duration or phase count")
    # traffic() gathers each client's sequential CRUD timings in pool.map order.
    offset = 0
    for index in range(clients):
        end = offset + len(range(index, records, clients))
        if sum(sum(values[offset:end]) for values in groups.values()) > elapsed:
            raise ValueError("Request durations exceed the available client time")
        offset = end
    return dict(elapsed_ns=elapsed, connections=clients, latency_ns=groups,
                requests_per_second=4 * records * 1e9 / elapsed, **tails(groups))


def median_interval(values):
    """Smallest symmetric order-statistic interval with >=95% sign coverage.

    The sampling unit is a whole pair of service processes. This assumes
    independent pairs with a common median. Shared host stalls can violate it.
    """
    ordered = sorted(values)
    n = len(ordered)
    outcomes = 2**n
    excluded = 0
    interval = None
    for i in range(n // 2):
        # At most 5% of possible sign assignments may fall outside either end.
        extra = 2 * comb(n, i)
        if 20 * (excluded + extra) > outcomes:
            break
        excluded += extra
        interval = dict(low=ordered[i], high=ordered[-1 - i], coverage=1 - excluded / outcomes)
    # E.g. two smoke pairs cannot give a finite 95% interval.
    return interval


def paired_p99(pairs):
    # Each entry pairs the two services from one round, even on odd turns
    # when the candidate runs first. Preserve the original ordering.
    deltas = [round(after["p99_ms"] - before["p99_ms"], 6) for before, after in pairs]
    return dict(candidate_minus_baseline=deltas, lower_rounds=sum(x < 0 for x in deltas),
                median=median(deltas), median_interval_95=median_interval(deltas),
                by_first_ms={name: median(deltas[i::2]) for i, name in enumerate(VARIANTS)})


def sqlite_summary(profiles, records):
    """Check every profiled run separately. Warmup and timed mutations both count."""
    writes = 3 * records
    commits = total = peak = 0
    for profile in profiles:
        # Replay the same per-group duration and histogram checks on the saved subset.
        bounds = profile["commit"]["duration_ns"]["upper_bounds"]
        if (not bounds or bounds[0] != 0 or bounds[-1] != 2**64 - 1
                or any(type(x) is not int for x in bounds) or bounds != sorted(set(bounds))):
            raise ValueError("Invalid SQL histogram bounds")
        backend_soak.sqlite_groups(dict(sqlite=profile, pause_ns=dict(upper_bounds=bounds)))
        count = profile["commit"]["calls"]
        if not (ceil(writes / 16) <= count <= writes and profile["begin"]["calls"] == count and
                profile["read"]["calls"] == records and profile["write"]["calls"] == writes and
                profile["control"]["calls"] == 2 * (writes - count)):
            raise ValueError("SQLite statement counts disagree with the verified CRUD workload")
        commits += count
        total += profile["commit"]["total_ns"]
        peak = max(peak, profile["commit"]["duration_ns"]["max"])
    return dict(commits=commits, writes=writes * len(profiles),
                writes_per_commit=writes * len(profiles) / commits,
                mean_commit_ms=total / commits / 1e6, max_commit_ms=peak / 1e6)


def summarize(variants, warm_records, records):
    for variant in variants.values():
        samples = variant["samples"]
        variant["medians"] = {k: median(row[k] for row in samples)
                              for k in ("requests_per_second", "p50_ms", "p95_ms", "p99_ms")}
        variant["pooled"] = tails({
            verb: [ns for row in samples for ns in row["latency_ns"][verb]] for verb in VERBS})
        if profiles := variant.get("sqlite_profiles"):
            variant["sqlite_summary"] = sqlite_summary(profiles, warm_records + records)
    pairs = list(zip(*(variants[name]["samples"] for name in VARIANTS), strict=True))
    paired = paired_p99(pairs)
    paired["methods"] = {verb: paired_p99([(a["methods"][verb], b["methods"][verb]) for a, b in pairs])
                         for verb in VERBS}
    return paired


def settings(clients, workers, slots, records, rounds, profiles):
    if not all(type(i) is int for i in (clients, workers, slots, records, rounds, profiles)):
        raise ValueError("Expected integer run settings")
    if not (1 <= clients <= 128 and clients <= slots <= 1024 and 1 <= workers <= 128):
        raise ValueError("Use 1..128 clients and workers, and clients..1024 slots")
    if not clients <= records <= 249 * clients:
        raise ValueError("Each client must receive 1..249 records for a persistent connection")
    if rounds < 2 or rounds % 2 or profiles < 0 or profiles % 2:
        raise ValueError("Use an even number of pairs >= 2 and a nonnegative even number of profiles")
    return dict(schema=2, flags=list(FLAGS), clients=clients, workers=workers, slots=slots,
                records=records, rounds=rounds, sqlite_samples=profiles,
                warmup_requests=8 * clients, measured_requests=4 * records,
                input_sha256=inputs(bench.records(records)), warmup_sha256=inputs(bench.records(2 * clients)),
                runner_sha256=digest(Path(__file__)), workload_sha256=digest(Path(bench.__file__)),
                server_driver_sha256=digest(ROOT / "tools/verify_store_api.py"),
                profile_driver_sha256=digest(Path(backend_soak.__file__)))


def alternating(count):
    return [list(VARIANTS[::1 if turn % 2 == 0 else -1]) for turn in range(count)]


def check_routes(variants):
    routes = [{path: sha for path, sha in variant["sources_sha256"].items()
               if path.startswith("CSharpX.Routing/")} for variant in variants.values()]
    if not routes[0] or routes[0] != routes[1]:
        raise ValueError("Copy the current routing library into the baseline before comparing StoreApi")


def verify(report, baseline, compiler=None):
    """Recompute statistics from integer timings and check source identity offline."""
    clients, records = report["clients"], report["records"]
    rounds, profiles = report["rounds"], report["sqlite_samples"]
    expected = settings(clients, report["workers"], report["slots"], records, rounds, profiles)
    for key, value in expected.items():
        if report[key] != value:
            raise ValueError(f"Unexpected {key}")
    if not re.fullmatch("[0-9a-f]{64}", report["compiler_sha256"]) or (
            compiler is not None and report["compiler_sha256"] != digest(compiler)):
        raise ValueError("Compiler hash mismatch")
    if (len(report["order"]) != rounds or len(report["sqlite_order"]) != profiles
            or report["order"] != alternating(rounds) or report["sqlite_order"] != alternating(profiles)
            or set(report["variants"]) != set(VARIANTS)):
        raise ValueError("Missing or out-of-order pair")
    check_routes(report["variants"])
    variants = {}
    for name, source in (("baseline", baseline), ("candidate", ROOT)):
        v = report["variants"][name]
        if v["sources_sha256"] != {k: digest(p) for k, p in files(source).items()}:
            raise ValueError(f"{name} sources changed")
        if not re.fullmatch("[0-9a-f]{64}", v["binary_sha256"]):
            raise ValueError(f"Invalid {name} binary hash")
        if len(v["samples"]) != rounds or len(v.get("sqlite_profiles", [])) != profiles:
            raise ValueError(f"Incomplete {name} samples")
        rows = [sample(s["latency_ns"], s["elapsed_ns"], clients, records) for s in v["samples"]]
        variants[name] = dict(sources_sha256=v["sources_sha256"], binary_sha256=v["binary_sha256"],
                              samples=rows)
        if profiles:
            variants[name]["sqlite_profiles"] = v["sqlite_profiles"]
    paired = summarize(variants, 2 * clients, records)
    if paired != report["paired_p99_ms"] or variants != report["variants"]:
        raise ValueError("Statistics do not match raw measurements")


def compare(args, work):
    config = settings(args.clients, args.workers, args.slots, args.records, args.rounds, args.sqlite_samples)
    compiler = args.compiler.resolve(strict=True)
    report = dict(**config, platform=platform.platform(), python=platform.python_version(),
                  compiler=subprocess.check_output([compiler, "--version"], text=True, timeout=20).strip(),
                  compiler_sha256=digest(compiler), variants={}, order=alternating(args.rounds),
                  sqlite_order=alternating(args.sqlite_samples))
    warm = bench.records(2 * args.clients)
    rows = bench.records(args.records)
    binaries = {}
    for name, source in (("baseline", args.baseline.resolve()), ("candidate", ROOT)):
        binaries[name], report["variants"][name] = build(compiler, source, work / name)
    check_routes(report["variants"])
    with ThreadPoolExecutor(args.clients) as pool:
        for turn, order in enumerate(report["order"]):
            for name in order:
                result = measure(pool, binaries[name], work / f"{turn}-{name}.db", rows, warm, args)
                report["variants"][name]["samples"].append(result)
        # Separate processes after all timing pairs. Include startup and warmup
        # in the SQL counters, and keep profiled times out of the medians.
        for turn, order in enumerate(report["sqlite_order"]):
            for name in order:
                db = work / f"sql-{turn}-{name}.db"
                groups = measure(pool, binaries[name], db, rows, warm, args, db.with_suffix(".json"))
                report["variants"][name].setdefault("sqlite_profiles", []).append(groups)
    report["paired_p99_ms"] = summarize(report["variants"], len(warm), len(rows))
    for name, variant in report["variants"].items():
        bench.check(digest(binaries[name]), variant["binary_sha256"])
        print(name, variant["medians"], "requests over 100 ms", variant["pooled"]["over_100ms"])
    paired = report["paired_p99_ms"]
    print("Paired median P99 change (ms)", paired["median"], "interval", paired["median_interval_95"])
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True, help="Baseline checkout or extracted SDK root")
    parser.add_argument("--compiler", type=Path, help="Use this compiler or check its digest during replay")
    parser.add_argument("--clients", type=int, default=8)
    parser.add_argument("--slots", type=int, default=32)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--records", type=int, default=512)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--sqlite-samples", type=int, default=0,
                        help="Additional alternating pairs with SQL histograms, excluded from timings")
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path)
    action.add_argument("--verify", type=Path, help="Recompute statistics from a saved report and verify source hashes")
    args = parser.parse_args()
    try:
        if args.verify:
            verify(json.loads(args.verify.read_bytes()), args.baseline, args.compiler)
            print("Verified source hashes, input, pairing, tail statistics and SQL summaries.")
        elif args.output.exists():
            parser.error("Use a fresh output file")
        else:
            run(args)
    except (OSError, ValueError, KeyError, TypeError, backend_soak.Failure) as exc:
        parser.error(str(exc))


def run(args):
    args.compiler = args.compiler or ROOT / "target/release" / ("csxx" + EXE)
    # Keep profiling, GC and scheduler overrides out of timing runs.
    for name in list(os.environ):
        if name.startswith("CSXX_") and name != "CSXX_CLANG":
            del os.environ[name]
    with TemporaryDirectory(prefix="CSharpX paired store ") as folder:
        report = compare(args, Path(folder))
    data = json.dumps(report, allow_nan=False)
    verify(json.loads(data), args.baseline, args.compiler)
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with args.output.open("x", encoding="utf-8") as output:
        output.write(data + "\n")


if __name__ == "__main__":
    main()
