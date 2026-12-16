"""Compare explicit close and Keep-Alive on the same SQLite CRUD application."""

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
import sys
from tempfile import TemporaryDirectory
from threading import Barrier
from time import perf_counter_ns

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from verify_store_api import check, client, serve


def records(count):
    result = []
    for index in range(count):
        original = f"day {index}: upload 'document' \u2605"
        update = f"day {index}: accepted"
        create = json.dumps({"text": original}, ensure_ascii=False).encode("utf-8")
        edit = json.dumps({"text": update, "revision": 1}).encode("utf-8")
        result.append((original, update, create, edit))
    return result


def traffic(pool, port, rows, clients, reuse, previous, *, trace_clock=None):
    clock = trace_clock or perf_counter_ns
    started = []
    barrier = Barrier(clients, action=lambda: started.append(clock()), timeout=30)
    headers = {"Content-Type": "application/json", "Connection": "keep-alive" if reuse else "close"}

    def session(index):
        timings = []
        replies = []
        first_socket = None

        def send(verb, path, body=None):
            nonlocal first_socket
            begin = clock()
            conn.request(verb, path, body, headers)
            response = conn.getresponse()
            payload = response.read()
            end = clock()
            if reuse:
                if first_socket is None:
                    first_socket = conn.sock
                if conn.sock is None or conn.sock is not first_socket:
                    raise RuntimeError("Lost the persistent socket")
            elif conn.sock is not None:
                raise RuntimeError("Server did not honor Connection: close")
            timings.append((verb, end, end - begin))
            replies.append((response.status, payload))
            return payload

        with closing(client(port)) as conn:
            barrier.wait()
            for _, _, create, edit in rows[index::clients]:
                result = send("POST", "/notes", create)
                path = f"/notes/{json.loads(result)['id']}"
                send("PUT", path, edit)
                send("GET", path)
                send("DELETE", path + "?revision=2")
        return timings, replies

    sessions = list(pool.map(session, range(clients)))
    elapsed = max(times[-1][1] for times, _ in sessions) - started[0]
    ids = []
    for index, (_, replies) in enumerate(sessions):
        for i, (original, update, _, _) in enumerate(rows[index::clients]):
            create, edit, read, delete = replies[i * 4:i * 4 + 4]
            item = json.loads(create[1])
            ids.append(item["id"])
            check((create[0], item), (201, dict(id=ids[-1], text=original, revision=1)))
            for status, body in (edit, read):
                check((status, json.loads(body)), (200, dict(id=ids[-1], text=update, revision=2)))
            check(delete, (204, b""))
    check(sorted(ids), list(range(previous + 1, previous + len(rows) + 1)))

    samples = [row for times, _ in sessions for row in times]
    delays = sorted(n for _, _, n in samples)
    result = dict(elapsed_ns=elapsed, requests_per_second=len(samples) * 1e9 / elapsed,
                  p50_ms=median(delays) / 1e6, p95_ms=delays[ceil(len(samples) * 0.95) - 1] / 1e6,
                  connections=clients if reuse else len(samples),
                  latency_ns={verb: [n for method, _, n in samples if method == verb]
                              for verb in ("POST", "PUT", "GET", "DELETE")})
    if trace_clock:
        # Align each method's latency with its start without sampling the clock
        # a second time on the hot path. Preserve the pool.map client ordering.
        result["start_ns"] = started[0]
        result["offsets_ns"] = {
            verb: [end - n - started[0] for method, end, n in samples if method == verb]
            for verb in result["latency_ns"]}
    return result


def measure(args, work, exe):
    rows = records(args.records)
    digest = hashlib.sha256(b"\n".join(value for row in rows for value in row[2:])).hexdigest()
    warm = records(args.clients)
    settings = dict(platform=platform.platform(), python=platform.python_version(),
                    compiler=subprocess.check_output([args.compiler, "--version"], text=True).strip(),
                    binary_sha256=hashlib.sha256(exe.read_bytes()).hexdigest(), input_sha256=digest,
                    records=args.records, requests=len(rows) * 4, warmup_requests=len(warm) * 4,
                    slots=args.slots, clients=args.clients, workers=args.workers, rounds=args.rounds)
    runs = []
    modes = ["close", "keep_alive"]
    with ThreadPoolExecutor(args.clients) as pool:
        for i in range(args.rounds):
            for mode in modes[::-1] if i % 2 else modes:
                database = work / f"{i}-{mode}.db"
                # A spare final GET keeps the server from closing the last
                # timed response when its finite request budget expires.
                count = settings["requests"] + settings["warmup_requests"] + 1
                with serve(exe, database, count, args.slots, args.workers, stress=False) as port:
                    traffic(pool, port, warm, args.clients, mode == "keep_alive", 0)
                    result = traffic(pool, port, rows, args.clients, mode == "keep_alive", len(warm))
                    with closing(client(port)) as probe:
                        probe.request("GET", "/health")
                        check(json.loads(probe.getresponse().read()), {"ok": True})
                with closing(sqlite3.connect(database)) as db:
                    check(db.execute("SELECT count(*) FROM notes").fetchone(), (0,))
                    check(db.execute("PRAGMA quick_check").fetchone(), ("ok",))
                runs.append(dict(round=i + 1, mode=mode, **result))
    medians = {}
    for mode in modes:
        medians[mode] = {key: median(run[key] for run in runs if run["mode"] == mode)
                         for key in ("requests_per_second", "p50_ms", "p95_ms", "connections")}
        m = medians[mode]
        print(f"{mode}: {m['requests_per_second']:.2f} requests/s, p50 {m['p50_ms']:.3f} ms, "
              f"p95 {m['p95_ms']:.3f} ms, {m['connections']:.0f} connections")
    return dict(settings=settings, medians=medians, runs=runs)


def main():
    arg = argparse.ArgumentParser(description=__doc__)
    binary = "csxx.exe" if os.name == "nt" else "csxx"
    arg.add_argument("--compiler", type=Path, default=ROOT / "target/release" / binary)
    arg.add_argument("--clients", type=int, default=8)
    arg.add_argument("--slots", type=int, default=32)
    arg.add_argument("--workers", type=int, default=4)
    arg.add_argument("--records", type=int, default=128)
    arg.add_argument("--rounds", type=int, default=6)
    arg.add_argument("--output", type=Path)
    args = arg.parse_args()
    if not 1 <= args.clients <= 128 or not args.clients <= args.slots <= 1024:
        arg.error("use 1..128 clients and at least as many slots, up to 1024")
    if not 1 <= args.workers <= 128 or not 1 <= args.rounds <= 60:
        arg.error("use 1..128 workers and 1..60 rounds")
    if not args.clients <= args.records <= 249 * args.clients:
        arg.error("use 1..249 records per client")
    args.compiler = args.compiler.resolve()
    with TemporaryDirectory(prefix="CSharpX Store ") as temp:
        work = Path(temp)
        for name in ["CSharpX.Routing", "StoreApi"]:
            shutil.copytree(ROOT / "examples" / name, work / name,
                            ignore=shutil.ignore_patterns("bin", "obj"))
        subprocess.run([args.compiler, "build", work / "StoreApi", "--release"],
                       check=True, timeout=120)
        exe = work / "StoreApi/bin/Release" / ("StoreApi.exe" if os.name == "nt" else "StoreApi")
        report = measure(args, work, exe)
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
