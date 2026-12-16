"""Compare two StoreApi source trees using one compiler, rotating run order."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import hashlib
import json
from math import ceil
import os
from pathlib import Path
import platform
import shutil
import sqlite3
from statistics import median
import subprocess
from tempfile import TemporaryDirectory

import store_api as bench
from backend_soak import sqlite_groups

ROOT = Path(__file__).resolve().parents[1]
EXE = ".exe" if os.name == "nt" else ""


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build(compiler, source, work):
    sources = {}
    for name in ("CSharpX.Routing", "StoreApi"):
        project = work / name
        project.mkdir(parents=True)
        for path in sorted((source / "examples" / name).glob("*.csxx*")):
            if path.suffix in (".csxx", ".csxxproj"):
                target = project / path.name
                shutil.copyfile(path, target)
                sources[f"{name}/{path.name}"] = digest(target)
    subprocess.run([compiler, "build", work / "StoreApi", "--release", "--no-cache"],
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
        groups = sqlite_groups(json.loads(profile.read_bytes()))
        bench.check(groups["read"]["calls"], len(rows) + len(warm))
        bench.check(groups["write"]["calls"], 3 * (len(rows) + len(warm)))
        return groups
    groups = result.pop("latency_ns")
    times = sorted(value for group in groups.values() for value in group)
    bench.check(len(times), 4 * len(rows))
    result["p99_ms"] = times[ceil(0.99 * len(times)) - 1] / 1e6
    result["max_ms"] = times[-1] / 1e6
    result["over_100ms"] = sum(value > 100_000_000 for value in times)
    result["methods"] = {}
    for verb, values in groups.items():
        bench.check(len(values), len(rows))
        result["methods"][verb] = dict(
            requests=len(values), p99_ms=sorted(values)[ceil(0.99 * len(values)) - 1] / 1e6,
            max_ms=max(values) / 1e6, over_100ms=sum(value > 100_000_000 for value in values))
    return result


def compare(args, work):
    compiler = args.compiler.resolve(strict=True)
    warm = bench.records(2 * args.clients)
    rows = bench.records(args.records)
    data = b"\n".join(value for row in rows for value in row[2:])
    report = dict(schema=1, platform=platform.platform(), python=platform.python_version(),
                  compiler=subprocess.check_output([compiler, "--version"], text=True, timeout=20).strip(),
                  compiler_sha256=digest(compiler), runner_sha256=digest(Path(__file__)),
                  workload_sha256=digest(Path(bench.__file__)), input_sha256=hashlib.sha256(data).hexdigest(),
                  workers=args.workers, slots=args.slots, clients=args.clients, warmup_requests=4 * len(warm),
                  measured_requests=4 * len(rows), variants={}, order=[], sqlite_order=[])
    binaries = {}
    for name, source in (("baseline", args.baseline.resolve()), ("candidate", ROOT)):
        binaries[name], report["variants"][name] = build(compiler, source, work / name)
    routes = [{path: sha for path, sha in variant["sources_sha256"].items()
               if path.startswith("CSharpX.Routing/")} for variant in report["variants"].values()]
    if not routes[0] or routes[0] != routes[1]:
        raise ValueError("Copy the current routing library into the baseline before comparing StoreApi")
    with ThreadPoolExecutor(args.clients) as pool:
        for turn in range(args.rounds):
            order = list(binaries)[::1 if turn % 2 == 0 else -1]
            report["order"].append(order)
            for name in order:
                sample = measure(pool, binaries[name], work / f"{turn}-{name}.db", rows, warm, args)
                report["variants"][name]["samples"].append(sample)
        # Separate processes after all timing pairs. Include startup and warmup
        # in the SQL counters, and keep profiled times out of the medians.
        for turn in range(args.sqlite_samples):
            order = list(binaries)[::1 if turn % 2 == 0 else -1]
            report["sqlite_order"].append(order)
            for name in order:
                db = work / f"sql-{turn}-{name}.db"
                groups = measure(pool, binaries[name], db, rows, warm, args, db.with_suffix(".json"))
                report["variants"][name].setdefault("sqlite_profiles", []).append(groups)
    for name, variant in report["variants"].items():
        variant["medians"] = {k: median(row[k] for row in variant["samples"])
                              for k in ("requests_per_second", "p50_ms", "p95_ms", "p99_ms")}
        print(name, variant["medians"])
    pairs = list(zip(report["variants"]["baseline"]["samples"],
                     report["variants"]["candidate"]["samples"], strict=True))
    report["paired_p99_ms"] = dict(
        candidate_minus_baseline=[after["p99_ms"] - before["p99_ms"] for before, after in pairs],
        lower_rounds=sum(after["p99_ms"] < before["p99_ms"] for before, after in pairs))
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True, help="Baseline checkout or extracted SDK root")
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release" / ("csxx" + EXE))
    parser.add_argument("--clients", type=int, default=8)
    parser.add_argument("--slots", type=int, default=32)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--records", type=int, default=512)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--sqlite-samples", type=int, default=0,
                        help="Additional alternating pairs with SQL histograms, excluded from timings")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if not (1 <= args.clients <= 128 and args.clients <= args.slots <= 1024 and 1 <= args.workers <= 128):
        parser.error("Use 1..128 clients and workers, and clients..1024 slots")
    if not args.clients <= args.records <= 249 * args.clients:
        parser.error("Each client must receive 1..249 records for a persistent connection")
    if args.rounds < 2 or args.rounds % 2 or args.output.exists():
        parser.error("Use an even number of rounds >= 2 and a fresh output file")
    if args.sqlite_samples < 0 or args.sqlite_samples % 2:
        parser.error("Use a nonnegative even number of SQL profiles per variant")
    # Keep profiling, GC and scheduler overrides out of timing runs.
    for name in list(os.environ):
        if name.startswith("CSXX_") and name != "CSXX_CLANG":
            del os.environ[name]
    with TemporaryDirectory(prefix="CSharpX paired store ") as folder:
        report = compare(args, Path(folder))
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with args.output.open("x", encoding="utf-8") as output:
        json.dump(report, output, indent=2)
        output.write("\n")


if __name__ == "__main__":
    main()
