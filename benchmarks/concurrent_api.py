"""Compare serial and concurrent service on identical 0.18 loopback JSON uploads."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from math import ceil
import os
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Barrier
from time import perf_counter_ns

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from verify_concurrent_api import check, decode, post, serve, summary


def inputs(requests, length):
    # Keep the generation algorithm independent of Python RNG versions.
    batches = []
    expected = []
    for number in range(requests):
        values = [((number + 1) * 1367 + i * 32401) % 1000003 - 500001 for i in range(length)]
        batches.append(json.dumps(values, separators=(",", ":")).encode("ascii"))
        expected.append(summary(0, values))
    return batches, expected


def traffic(pool, port, clients, payloads, expected, previous):
    # Give each client one outstanding request. All clients start together.
    starts = []
    gate = Barrier(clients, action=lambda: starts.append(perf_counter_ns()), timeout=15)

    def upload(client):
        records = []
        gate.wait()
        for index in range(client, len(payloads), clients):
            begin = perf_counter_ns()
            result = post(port, "/reports", payloads[index])
            end = perf_counter_ns()
            records.append((index, result, end, end - begin))
        return records

    replies = [record for batch in pool.map(upload, range(clients)) for record in batch]
    elapsed = max(item[2] for item in replies) - starts[0]
    # Verify every response once the timed requests have all finished.
    ids = []
    for index, response, _, _ in replies:
        result = decode(response, 201)
        ids.append(result["id"])
        check(result, {**expected[index], "id": ids[-1]})
    check(sorted(ids), list(range(previous + 1, previous + len(payloads) + 1)))
    times = sorted(item[3] for item in replies)
    return dict(elapsed_ns=elapsed, requests_per_second=len(payloads) * 1e9 / elapsed,
                p50_ms=median(times) / 1e6, p95_ms=times[ceil(len(times) * 0.95) - 1] / 1e6,
                latencies_ns=times)


def measure(args, exe):
    payloads, expected = inputs(args.requests, args.samples)
    warmups = args.clients * 2
    settings = {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "compiler": subprocess.check_output([args.compiler, "--version"], text=True).strip(),
        "binary_sha256": hashlib.sha256(exe.read_bytes()).hexdigest(),
        "input_sha256": hashlib.sha256(b"\n".join(payloads)).hexdigest(),
        "payload_bytes": sum(map(len, payloads)),
        "samples_per_request": args.samples,
        "requests": args.requests,
        "warmups": warmups,
        "rounds": args.rounds,
        "workers": args.workers,
        "clients": args.clients,
    }
    runs = []
    with ThreadPoolExecutor(max_workers=args.clients) as pool:
        for turn in range(args.rounds):
            for slots in ([1, args.slots] if turn % 2 == 0 else [args.slots, 1]):
                with serve(exe, warmups + args.requests, slots, args.workers, False) as port:
                    traffic(pool, port, args.clients, payloads[:warmups], expected[:warmups], 0)
                    result = traffic(pool, port, args.clients, payloads, expected, warmups)
                    runs.append(dict(round=turn + 1, slots=slots, **result))
    medians = {}
    for count in (1, args.slots):
        timing = [run for run in runs if run["slots"] == count]
        row = {key: median(run[key] for run in timing)
               for key in ("requests_per_second", "p50_ms", "p95_ms")}
        medians[str(count)] = row
        unit = "slot" if count == 1 else "slots"
        print(f"{count} {unit}, {row['requests_per_second']:.2f} requests/s, "
              f"p50 {row['p50_ms']:.3f} ms, p95 {row['p95_ms']:.3f} ms")
    return {"settings": settings, "medians": medians, "runs": runs}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    binary = "csxx.exe" if os.name == "nt" else "csxx"
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release" / binary)
    parser.add_argument("--requests", type=int, default=128)
    parser.add_argument("--samples", type=int, default=2048)
    parser.add_argument("--clients", type=int, default=8)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--slots", type=int, default=8)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if not (1 <= args.clients <= 16 and 2 <= args.slots <= 16 and 1 <= args.workers <= 128):
        parser.error("use 1..16 clients, 2..16 slots and 1..128 workers")
    if not (1 <= args.rounds <= 60 and 1 <= args.samples <= 4096 and
            2 * args.clients <= args.requests <= 4096):
        parser.error("use 1..60 rounds, 1..4096 samples and 2 * clients..4096 requests")
    args.compiler = args.compiler.resolve()
    with TemporaryDirectory(prefix="CSharpX service ") as temp:
        project = Path(temp) / "ConcurrentApi"
        shutil.copytree(ROOT / "examples/ConcurrentApi", project,
                        ignore=shutil.ignore_patterns("bin", "obj"))
        subprocess.run([args.compiler, "build", project, "--release"], check=True, timeout=120)
        exe = project / "bin/Release" / ("ConcurrentApi.exe" if os.name == "nt" else "ConcurrentApi")
        report = measure(args, exe)
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
