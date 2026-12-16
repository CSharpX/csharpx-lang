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


def measure(pool, exe, db, rows, warm, args):
    # Reserve a final probe so the service keeps all timed sockets open.
    budget = 4 * (len(rows) + len(warm)) + 1
    with bench.serve(exe, db, budget, args.slots, args.workers, stress=False) as port:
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
    times = sorted(value for group in result.pop("latency_ns").values() for value in group)
    bench.check(len(times), 4 * len(rows))
    result["p99_ms"] = times[ceil(0.99 * len(times)) - 1] / 1e6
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
                  measured_requests=4 * len(rows), variants={}, order=[])
    binaries = {}
    for name, source in (("baseline", args.baseline.resolve()), ("candidate", ROOT)):
        binaries[name], report["variants"][name] = build(compiler, source, work / name)
    with ThreadPoolExecutor(args.clients) as pool:
        for turn in range(args.rounds):
            order = list(binaries)[::1 if turn % 2 == 0 else -1]
            report["order"].append(order)
            for name in order:
                sample = measure(pool, binaries[name], work / f"{turn}-{name}.db", rows, warm, args)
                report["variants"][name]["samples"].append(sample)
    for name, variant in report["variants"].items():
        variant["medians"] = {k: median(row[k] for row in variant["samples"])
                              for k in ("requests_per_second", "p50_ms", "p95_ms", "p99_ms")}
        print(name, variant["medians"])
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
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if not (1 <= args.clients <= 128 and args.clients <= args.slots <= 1024 and 1 <= args.workers <= 128):
        parser.error("Use 1..128 clients and workers, and clients..1024 slots")
    if not args.clients <= args.records <= 249 * args.clients:
        parser.error("Each client must receive 1..249 records for a persistent connection")
    if args.rounds < 2 or args.rounds % 2 or args.output.exists():
        parser.error("Use an even number of rounds >= 2 and a fresh output file")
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
