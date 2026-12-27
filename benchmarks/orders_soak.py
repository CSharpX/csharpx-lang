"""Run one sustained native HTTPS + PostgreSQL service in an isolated local cluster."""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, ExitStack
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import monotonic, sleep

from backend_soak import check_growth, check_summary, digest, handle_count, require
from verify_orders_api import Server, build, credentials, order
from verify_soak import MIB, resident_bytes
from verify_store_api import check
from with_postgres import cluster

ROOT = Path(__file__).resolve().parents[1]
CLIENTS = 4
REQUESTS = 2 * CLIENTS + 9
BUDGET = 65536


def now():
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


def publish(folder, name, data):
    pending = folder / (name + ".tmp")
    pending.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    pending.replace(folder / (name + ".json"))


def wave(s, clients, pool, key):
    path = f"/orders/{key}"
    payload = {"quantity": 4}
    c = clients[0]

    def put(peer):
        status, result = s.send(peer, "PUT", path, (200, 201), payload)
        check(result, order(key, 4))
        return status

    def cancel(peer):
        s.send(peer, "DELETE", path, 204)

    check(Counter(pool.map(put, clients)), {201: 1, 200: CLIENTS - 1})
    check(s.send(c, "GET", path, 200)[1], order(key, 4))
    check(s.send(c, "GET", "/stock", 200)[1], {"available": 60})
    # The shortage must roll back even the insert of the new order key.
    s.send(c, "PUT", f"/orders/{key+1}", 409, {"quantity": 64})
    s.send(c, "GET", f"/orders/{key+1}", 404)
    list(pool.map(cancel, clients))
    check(s.send(c, "GET", path, 200)[1], order(key, 4, "cancelled"))
    check(s.send(c, "PUT", path, 200, payload)[1], order(key, 4, "cancelled"))
    check(s.send(c, "GET", "/stock", 200)[1], {"available": 64})
    s.send(c, "GET", "/stock", 401, token=False)
    s.send(c, "PUT", path, 413, b"x" * 257)


def exercise(args, status, work, s):
    profile = work / "summary.json"
    samples = []
    interval = max(1, min(60, args.seconds // 8))
    count = args.seconds * REQUESTS
    start = monotonic()
    status.update(phase="starting", target_requests=count, target_seconds=args.seconds)
    with s.serve(count + 1, CSXX_GC_PROFILE=str(profile), CSXX_GC_PROFILE_MODE="summary",
                 CSXX_GC_PROCESS_REUSE_BYTES=str(BUDGET), CSXX_GC_TASK_REUSE_BYTES="8192") as proc:
        status.update(phase="load", server_pid=proc.pid, started_utc=now())
        start = monotonic()

        def sample(phase):
            rss, fds = resident_bytes(proc.pid), handle_count(proc.pid)
            require(0 < rss <= args.max_rss_mib * MIB, "rss", f"Working set out of range: {rss}")
            require(fds > 0, "handles", "Missing handle count")
            sessions = int(s.sql("SELECT count(*) FROM pg_stat_activity WHERE "
                                 "backend_type='client backend' AND datname=current_database() AND pid<>pg_backend_pid()"))
            require(0 < sessions <= 8, "pool", f"Unexpected idle session count: {sessions}")
            data = dict(phase=phase, seconds=round(monotonic() - start, 3), rss_bytes=rss,
                        handles=fds, sessions=sessions,
                        database_bytes=int(s.sql("SELECT pg_database_size(current_database())")))
            samples.append(data)
            status["sample"] = data
            if len(samples) >= 4:
                status["memory"] = check_growth(samples, args)
            publish(args.out, "samples", samples)

        with ExitStack() as stack, ThreadPoolExecutor(CLIENTS) as pool:
            clients = [stack.enter_context(closing(s.client())) for _ in range(CLIENTS)]
            for i in range(1, args.seconds + 1):
                tick = monotonic()
                if (args.out / "STOP").exists():
                    raise InterruptedError("Stop requested")
                wave(s, clients, pool, i)
                check(sum(s.replies.values()), i * REQUESTS)
                check(s.logs.invalid, False)
                if i == 1 or i == args.seconds or i % interval == 0:
                    sample("load")
                status.update(checked_requests=i * REQUESTS, completed_waves=i,
                              elapsed_seconds=round(monotonic() - start, 3), updated_utc=now())
                if i == 1 or i == args.seconds or i % min(interval, 10) == 0:
                    publish(args.out, "status", status)
                sleep(max(0, tick + 1 - monotonic()))
        status["load_seconds"] = round(monotonic() - start, 3)
        require(monotonic() - start >= args.seconds, "duration", "Load ended early")
        status["phase"] = "drain"
        sample("idle")
        publish(args.out, "status", status)
        with closing(s.client()) as c:
            check(s.send(c, "GET", "/stock", 200)[1], {"available": 64})
    summary = json.loads(profile.read_bytes())
    check_summary(summary, "normal", BUDGET)
    require(profile.stat().st_size <= 65536, "gc", "Oversized summary")
    publish(args.out, "gc", summary)
    status.update(phase="restart", gc_collections=summary["totals"]["collections"],
                  peak_cache_bytes=summary["peak_process_retained_bytes"],
                  final_cache_bytes=summary["final_process_retained_bytes"])
    status.pop("server_pid")
    publish(args.out, "status", status)
    with s.serve(2), closing(s.client()) as c:
        check(s.send(c, "GET", "/stock", 200)[1], {"available": 64})
        check(s.send(c, "GET", f"/orders/{args.seconds}", 200)[1], order(args.seconds, 4, "cancelled"))
    check(s.sql("SELECT count(*),min(id),max(id),bool_and(cancelled AND quantity=4) FROM csxx_orders"),
          f"{args.seconds}|1|{args.seconds}|t")
    check(s.sql("SELECT available FROM csxx_stock"), "64")
    status.update(orders_checked=args.seconds, restart_verified=True, logged_responses=count + 3,
                  sql_audit={"cancelled": args.seconds, "available": 64, "quantity": 4})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--bindir", type=Path)
    parser.add_argument("--examples", type=Path, default=ROOT / "examples",
                        help="Use examples from an extracted SDK")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--max-rss-mib", type=int, default=128)
    parser.add_argument("--max-growth-mib", type=int, default=24)
    parser.add_argument("--max-handle-growth", type=int, default=32)
    args = parser.parse_args()
    if not 4 <= args.seconds <= 86400 or min(args.max_growth_mib, args.max_rss_mib, args.max_handle_growth) < 1:
        parser.error("Use 4..86400 seconds and positive limits")
    args.out.mkdir(parents=True, exist_ok=False)
    status = dict(schema=1, state="running", verified=False, phase="build", runner_pid=os.getpid(),
                  checked_requests=0, updated_utc=now(), driver_sha256=digest(Path(__file__)),
                  limits=dict(rss_mib=args.max_rss_mib, growth_mib=args.max_growth_mib,
                              handles=args.max_handle_growth, sessions=8))
    publish(args.out, "status", status)

    def stop(signum, frame):
        raise InterruptedError("Interrupted")

    signal.signal(signal.SIGTERM, stop)
    try:
        with TemporaryDirectory(prefix="CSharpX orders soak ") as directory:
            work = Path(directory)
            exe = build(args.compiler, work, args.examples)
            files = credentials(work)
            status.update(compiler=subprocess.check_output([args.compiler, "--version"], text=True).strip(),
                          compiler_sha256=digest(args.compiler), binary_sha256=digest(exe),
                          sources_sha256={p.relative_to(work).as_posix(): digest(p)
                                          for p in sorted(work.glob("*/*.csxx*"))})
            with cluster(args.bindir) as env:
                s = Server(exe, files, env)
                status["postgres"] = s.sql("SHOW server_version")
                exercise(args, status, work, s)
        status.update(state="verified", phase="complete", verified=True, updated_utc=now())
        publish(args.out, "status", status)
        print(f"Verified {status['checked_requests']} replies, access logs, process budgets and restart.")
    except BaseException as error:
        status.update(state="stopped" if isinstance(error, (KeyboardInterrupt, InterruptedError)) else "failed",
                      error=type(error).__name__, updated_utc=now())
        publish(args.out, "status", status)
        raise


if __name__ == "__main__":
    main()
