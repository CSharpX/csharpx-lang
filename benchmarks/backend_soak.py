"""Exercise one long-lived native StoreApi process per GC mode on loopback."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager, ExitStack
import ctypes
import hashlib
from http.client import HTTPException
import json
from math import ceil
import os
from pathlib import Path
import platform
import re
import shutil
import sqlite3
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Barrier
from time import monotonic, perf_counter_ns, sleep

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from verify_soak import EXE, MIB, STATS, resident_bytes
from verify_store_api import client

HEALTH = {"ok": True}
STALE = {"error": "stale revision"}
SUMMARY_WAVES = 8


class Failure(RuntimeError):
    def __init__(self, category, message):
        self.category = category
        super().__init__(message)


def require(test, category, message):
    if not test:
        raise Failure(category, message)


def handle_count(pid):
    if os.name == "nt":
        from ctypes.wintypes import DWORD
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = ctypes.c_void_p
        handle = ctypes.c_void_p(kernel.OpenProcess(0x0400, False, pid))
        if not handle:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            count = DWORD()
            if not kernel.GetProcessHandleCount(handle, ctypes.byref(count)):
                raise ctypes.WinError(ctypes.get_last_error())
            return count.value
        finally:
            kernel.CloseHandle(handle)
    if sys.platform == "darwin":
        # PROC_PIDLISTFDS returns bytes of proc_fdinfo (int32 fd, uint32 type).
        info = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True).proc_pidinfo
        size = info(pid, 1, 0, None, 0)
        require(size > 0, "handles", "Cannot size the descriptor list")
        buf = ctypes.create_string_buffer(size + 1024)
        size = info(pid, 1, 0, buf, len(buf))
        require(0 < size < len(buf) and size % 8 == 0, "handles", "Cannot count descriptors")
        return size // 8
    return len(list(Path(f"/proc/{pid}/fd").iterdir()))


def sample(samples, pid, start, phase, args):
    rss = resident_bytes(pid)
    handles = handle_count(pid)
    samples.append(dict(phase=phase, seconds=monotonic() - start, rss_bytes=rss, handles=handles))
    require(0 < rss <= args.max_rss_mib * MIB, "rss", f"RSS outside budget at {rss} bytes")
    require(handles > 0, "handles", "Missing process handles")
    if phase == "load" and len(samples) >= 5:
        check_growth(samples, args)


def check_growth(samples, args):
    # Compare the first three steady-state samples to every subsequent rolling median.
    points = [s for s in samples if s["phase"] in ("warm", "load")]
    require(len(points) >= 4, "sampling", "Too few memory samples")
    result = {}
    for key, limit in (("rss_bytes", args.max_growth_mib * MIB), ("handles", args.max_handle_growth)):
        values = [s[key] for s in points]
        baseline = median(values[:3])
        worst = max(median(values[i:i + 3]) for i in range(len(values) - 2))
        growth = max(worst, samples[-1][key] if samples[-1]["phase"] == "idle" else 0) - baseline
        require(growth <= limit, key, f"{key} grew by {growth} (budget {limit})")
        result[key] = dict(baseline=baseline, peak=max(s[key] for s in samples),
                           max_growth=growth, idle=samples[-1][key])
    return result


@contextmanager
def serve(exe, db, budget, args, mode, result, profile=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith("CSXX_")}
    env.update(CSXX_WORKERS=str(args.workers), CSXX_GC_STRESS=str(int(mode == "stress")),
               CSXX_GC_STATS="1")
    if profile:
        env.update(CSXX_GC_PROFILE=str(profile), CSXX_GC_PROFILE_MODE="summary")
    out, err = db.with_suffix(".out"), db.with_suffix(".err")
    cmd = [exe, db, "0", str(budget), str(args.slots)]
    with out.open("wb") as stdout, err.open("wb") as stderr:
        proc = subprocess.Popen(cmd, env=env, cwd=db.parent, stdout=stdout, stderr=stderr)
        try:
            deadline = monotonic() + 20
            while not (banner := out.read_bytes()).endswith(b"\n"):
                if proc.poll() is not None or monotonic() >= deadline:
                    raise Failure("start", f"No listening port, stderr={err.read_bytes()!r}")
                sleep(0.01)
            match = re.fullmatch(rb"Listening on http://127\.0\.0\.1:(\d+)\r?\n", banner)
            require(match, "start", f"Unexpected startup message {banner!r}")
            yield proc.pid, int(match[1])
            try:
                code = proc.wait(timeout=20)
            except subprocess.TimeoutExpired as exc:
                raise Failure("drain", "Server did not drain within 20s") from exc
            message = err.read_text().strip()
            stats = STATS.fullmatch(message)
            require(code == 0 and out.read_bytes() == banner and stats, "drain",
                    f"Server exit={code}, stderr={message!r}")
            keys = ["collections", "reclaimed_bytes", "peak_bytes", "heap_bytes"]
            result["gc_stats"] = dict(zip(keys, map(int, stats.groups())))
            result["drained_requests"] = budget
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)


class Session:
    def __init__(self, port):
        self.conn = client(port)
        self.count = 0
        self.timings = []

    def close(self):
        self.conn.close()

    def send(self, verb, path, expected, body=None, *, last=False):
        if isinstance(body, dict):
            body = json.dumps(body, ensure_ascii=False).encode("utf-8")
        previous = self.conn.sock
        begin = perf_counter_ns()
        try:
            self.conn.request(verb, path, body, {"Content-Type": "application/json"})
            response = self.conn.getresponse()
            payload = response.read()
        except TimeoutError as exc:
            raise Failure("timeout", f"{verb} {path} timed out") from exc
        except (OSError, HTTPException) as exc:
            raise Failure("transport", f"{verb} {path} failed with {exc}") from exc
        us = ceil((perf_counter_ns() - begin) / 1000)
        require(us <= 20_000_000, "timeout", f"{verb} {path} took {us} us")
        status = response.status
        require(status in expected, "status", f"{verb} {path} returned {status}, expected {list(expected)}")
        self.count += 1
        if last or self.count % 1000 == 0:
            require(self.conn.sock is None, "reuse", "Expected connection close")
        else:
            require(self.conn.sock is not None and (previous is None or previous is self.conn.sock),
                    "reuse", "Lost Keep-Alive socket")
        require(response.getheader("Content-Type") == "application/json", "content", "Wrong media type")
        try:
            value = None if status == 204 and not payload else json.loads(payload)
        except ValueError as exc:
            raise Failure("content", f"{verb} {path} returned invalid JSON") from exc
        wanted = expected[status]
        if status == 201 and "id" not in wanted:
            require(isinstance(value, dict) and type(value.get("id")) is int, "content", "Missing ID")
            wanted = dict(wanted, id=value["id"])
        matches = (not payload if status == 204 else value == wanted and
                   all(type(value[k]) is type(v) for k, v in wanted.items()))
        require(matches, "content",
                f"{verb} {path} expected {wanted!r}, received {value!r}")
        self.timings.append((status, us))
        return status, value


def wave(pool, clients, index):
    """All clients first contend for the same revision, then operate on private notes."""
    n = len(clients)
    gate = Barrier(n, timeout=20)

    def mutate(i):
        send = clients[i].send
        text = f"wave {index}, writer {i} '\u2605'\n"
        winner = dict(id=1, text=text, revision=index + 2)
        gate.wait()
        status, _ = send("PUT", "/notes/1", {200: winner, 409: STALE},
                         dict(text=text, revision=index + 1))
        _, note = send("POST", "/notes", {201: dict(text=text, revision=1)}, dict(text=text))
        path = f"/notes/{note['id']}"
        send("GET", path, {200: note})
        edit = dict(note, text=text + "updated", revision=2)
        send("PUT", path, {200: edit}, dict(text=edit["text"], revision=1))
        send("DELETE", path + "?revision=1", {409: STALE})
        send("DELETE", path + "?revision=2", {204: None})
        send("GET", path, {404: {"error": "note not found"}})
        send("POST", "/notes", {400: {"error": "invalid note or revision"}}, b"{")
        return winner if status == 200 else None, note["id"]

    replies = list(pool.map(mutate, range(n)))
    winners = [winner for winner, _ in replies if winner]
    require(len(winners) == 1, "conflict", f"Expected one winning writer, got {len(winners)}")
    first = 2 + n * index
    require(sorted(i for _, i in replies) == list(range(first, first + n)), "ids", "Unexpected note IDs")
    clients[0].send("GET", "/notes/1", {200: winners[0]})
    clients[0].send("GET", "/health", {200: HEALTH})
    return winners[0]


def metrics(timings, statuses, elapsed, clients, waves):
    expected = {200: 2 * clients + 3, 201: clients, 204: clients,
                400: clients, 404: clients, 409: 2 * clients - 1}
    require(statuses == {k: v * waves for k, v in expected.items()}, "accounting", "Status mix changed")
    count = sum(statuses.values())
    require(sum(timings.values()) == count, "accounting", "Missing latency samples")
    ordered = sorted(timings.items())
    percentiles = {}
    for percentile in (50, 95, 99):
        rank = ceil(count * percentile / 100)
        for us, frequency in ordered:
            rank -= frequency
            if rank <= 0:
                percentiles[f"p{percentile}_us"] = us
                break
    return dict(seconds=elapsed, requests=count, statuses=dict(statuses),
                requests_per_second=count / elapsed,
                success_per_second=sum(n for code, n in statuses.items() if code < 300) / elapsed,
                latency_upper_us=ordered, **percentiles)


def load(args, pool, clients, pid, result, summary, start):
    per_second = args.waves_per_second
    warmup = 0 if summary else args.warmup_seconds * per_second
    waves = SUMMARY_WAVES if summary else args.seconds * per_second
    samples = result["samples"] = []
    if not summary:
        sample(samples, pid, start, "ready", args)
    clients[0].send("POST", "/notes", {201: dict(id=1, text="seed", revision=1)}, {"text": "seed"})
    clients[0].timings.clear()
    timings, statuses = Counter(), Counter()
    # At most 600 intervals, normally once per second. Short smokes need
    # enough observations for a rolling median too.
    every = max(ceil(waves / 600), min(per_second, waves // 6))
    period = 0 if summary else 1 / per_second
    late = 0
    for i in range(warmup + waves):
        if i == warmup:
            if not summary:
                sample(samples, pid, start, "warm", args)
            begin = monotonic()
        tick = monotonic()
        survivor = wave(pool, clients, i)
        for c in clients:
            if i >= warmup:
                for status, us in c.timings:
                    statuses[status] += 1
                    # Round up beyond 10 ms, keeping the histogram bounded by
                    # the request deadline even for a day of traffic.
                    timings[us if us <= 10000 else ceil(us / 1000) * 1000] += 1
            c.timings.clear()
        done = i + 1 - warmup
        if not summary and done > 0:
            late += monotonic() - tick > period
            if done % every == 0 or done == waves:
                sample(samples, pid, start, "load", args)
                samples[-1]["waves"] = done
        if period:
            sleep(max(0, tick + period - monotonic()))
    stats = metrics(timings, statuses, monotonic() - begin, len(clients), waves)
    if not summary:
        result.update(load=stats, slow_waves=late, warmup_requests=warmup * (8 * len(clients) + 2),
                      connections=sum(ceil(c.count / 1000) for c in clients))
        if args.max_p99_ms:
            require(stats["p99_us"] <= args.max_p99_ms * 1000, "latency", "p99 exceeded budget")
        if args.min_requests_per_second:
            require(stats["requests_per_second"] >= args.min_requests_per_second, "throughput",
                    "Checked request rate below budget")
    return survivor


def check_summary(report, mode):
    require(report["schema"] == 2 and report["events"] == [] and report["heap_count"] > 1,
            "gc", "Expected a bounded multi-heap summary")
    t = report["totals"]
    require(all(type(v) is int and v >= 0 for v in t.values()), "gc", "Invalid GC counters")
    allocated = t["allocated_bytes"]
    require(allocated > 0 and t["alloc_count"] > 0 and t["collections"] > 0 and
            t["reclaimed_bytes"] > 0 and report["object_header_bytes"] > 0 and
            allocated == t["payload_bytes"] + t["alloc_count"] * report["object_header_bytes"] and
            allocated == t["fresh_bytes"] + t["reused_bytes"] and
            allocated == t["reclaimed_bytes"] + t["disposed_bytes"] and
            t["transferred_in"] == t["transferred_out"] > 0, "gc", "GC byte totals did not balance")
    require(0 <= report["max_live_after_gc"] <= report["max_heap_bytes"] <= allocated and
            0 <= report["max_task_retained_bytes"] <= report["task_reuse_limit_bytes"] and
            report["max_task_retained_bytes"] <= report["max_retained_bytes"] <=
            max(report["reuse_limit_bytes"], report["task_reuse_limit_bytes"]),
            "gc", "Inconsistent heap or cache high-water marks")
    if mode == "stress":
        require(t["reused_bytes"] == report["max_retained_bytes"] == 0, "gc", "Reuse under stress")
    for key in ("pause_ns", "safepoint_wait_ns"):
        h = report[key]
        bounds, counts = h["upper_bounds"], h["counts"]
        require(1 < len(bounds) == len(counts) and sorted(set(bounds)) == bounds and
                bounds[0] == 0 and bounds[-1] == 2 ** 64 - 1 and
                all(type(n) is int and n >= 0 for n in counts) and sum(counts) == t["collections"],
                "gc", f"Inconsistent {key} histogram")
        last = max((i for i, count in enumerate(counts) if count), default=0)
        lower = bounds[last - 1] if last else -1
        require(lower < h["max"] <= bounds[last] and h["max"] <= t[key] <= h["max"] * t["collections"],
                "gc", f"Inconsistent {key} maximum or total")


def run(args, exe, mode, result, summary=False):
    result.update(mode=mode, profiled=summary)
    db = exe.parent / f"{mode}-{summary}.db"
    profile = db.with_suffix(".json") if summary else None
    waves = SUMMARY_WAVES if summary else (args.seconds + args.warmup_seconds) * args.waves_per_second
    budget = waves * (8 * args.clients + 2) + 2
    start = monotonic()
    with serve(exe, db, budget, args, mode, result, profile) as (pid, port):
        with ExitStack() as stack, ThreadPoolExecutor(args.clients) as pool:
            clients = [stack.enter_context(closing(Session(port))) for _ in range(args.clients)]
            survivor = load(args, pool, clients, pid, result, summary, start)
        if not summary:
            sleep(0.25 if args.smoke else 2)
            sample(result["samples"], pid, start, "idle", args)
            result["memory"] = check_growth(result["samples"], args)
        with closing(Session(port)) as probe:
            probe.send("GET", "/health", {200: HEALTH}, last=True)
    result["process_seconds"] = monotonic() - start
    gc = result["gc_stats"]
    require(gc["collections"] > 0 and gc["reclaimed_bytes"] > 0 and
            gc["peak_bytes"] >= gc["heap_bytes"], "gc", "Missing or inconsistent main-heap collections")
    if summary:
        require(profile.stat().st_size <= 65536, "gc", "Oversized GC summary")
        result["gc_summary"] = json.loads(profile.read_bytes())
        check_summary(result["gc_summary"], mode)
    else:
        # Check persisted state through a new process, then independently
        # inspect every remaining row and the auto-increment high water mark.
        restart = result["restart"] = {}
        with serve(exe, db, 2, args, mode, restart) as (_, port), closing(Session(port)) as probe:
            probe.send("GET", "/notes/1", {200: survivor})
            probe.send("GET", "/health", {200: HEALTH}, last=True)
    with closing(sqlite3.connect(db)) as sql:
        require(sql.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "sqlite", "Integrity check failed")
        rows = sql.execute("SELECT id, text, revision FROM notes LIMIT 2").fetchall()
        require(rows == [(1, survivor["text"], survivor["revision"])], "sqlite", "Wrong persisted notes")
        seq = sql.execute("SELECT seq FROM sqlite_sequence WHERE name='notes'").fetchone()
        require(seq == (1 + args.clients * waves,), "sqlite", "Wrong committed note count")
        result["sqlite"] = dict(integrity="ok", survivor=survivor, sequence=seq[0])


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def bench(args, result):
    compiler = args.compiler.resolve()
    result.update(platform=platform.platform(), python=platform.python_version(),
                  compiler=subprocess.check_output([compiler, "--version"], text=True, timeout=20).strip(),
                  compiler_sha256=digest(compiler), runner_sha256=digest(Path(__file__)))
    with TemporaryDirectory(prefix="CSharpX backend soak ") as directory:
        work = Path(directory).resolve()
        hashes = {}
        for project in ("StoreApi", "CSharpX.Routing"):
            shutil.copytree(ROOT / "examples" / project, work / project, ignore=shutil.ignore_patterns("bin", "obj"))
            for path in sorted((work / project).glob("*.csxx*")):
                hashes[path.relative_to(work).as_posix()] = digest(path)
        subprocess.run([compiler, "build", work / "StoreApi", "--release"], cwd=work, timeout=120, check=True)
        exe = work / "StoreApi/bin/Release" / ("StoreApi" + EXE)
        result.update(binary_sha256=digest(exe), sources_sha256=hashes, runs=[])
        modes = ("normal", "stress") if args.gc == "both" else (args.gc,)
        for summary in ([False, True] if args.summary else [False]):
            for mode in modes:
                print(f"Running {mode} GC, summary={summary}", flush=True)
                current = {}
                result["runs"].append(current)
                run(args, exe, mode, current, summary)
                if not summary:
                    data = current["load"]
                    print(f"{data['requests']} checked requests, {data['requests_per_second']:.2f}/s, "
                          f"p99 <= {data['p99_us']} us, sampled RSS peak "
                          f"{current['memory']['rss_bytes']['peak'] / MIB:.2f} MiB", flush=True)


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release" / ("csxx" + EXE))
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--smoke", action="store_true", help="Use a short, fixed CI workload")
    parser.add_argument("--summary", action="store_true", help="Also check schema 2 GC summaries (0.26+)")
    parser.add_argument("--gc", choices=("normal", "stress", "both"), default="both")
    parser.add_argument("--clients", type=int, default=8)
    parser.add_argument("--slots", type=int, default=32)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--seconds", type=int, default=60, help="Minimum paced duration per GC mode")
    parser.add_argument("--warmup-seconds", type=int, default=2)
    parser.add_argument("--waves-per-second", type=int, default=10)
    parser.add_argument("--max-rss-mib", type=int, default=128)
    parser.add_argument("--max-growth-mib", type=int, default=24)
    parser.add_argument("--max-handle-growth", type=int, default=32)
    parser.add_argument("--max-p99-ms", type=int, help="Optional measured latency ceiling")
    parser.add_argument("--min-requests-per-second", type=int, help="Optional measured request rate floor")
    args = parser.parse_args(argv)
    if args.smoke:
        args.seconds, args.warmup_seconds, args.waves_per_second, args.clients = 2, 1, 4, 4
    if not (2 <= args.clients <= 128 and args.clients <= args.slots <= 1024 and 1 <= args.workers <= 128):
        parser.error("Use 2..128 clients, clients..1024 slots and 1..128 workers")
    if not (1 <= args.seconds <= 86400 and 0 <= args.warmup_seconds <= 3600 and
            1 <= args.waves_per_second <= 1000 and args.seconds * args.waves_per_second >= 3):
        parser.error("Use 1..86400 seconds, 0..3600 warmup seconds, 1..1000 waves/s and at least 3 load waves")
    if (args.seconds + args.warmup_seconds) * args.waves_per_second * (8 * args.clients + 2) + 2 >= 2 ** 31:
        parser.error("Request budget exceeds StoreApi's signed 32-bit limit")
    if args.max_rss_mib < 1 or args.max_growth_mib < 0 or args.max_handle_growth < 0:
        parser.error("Use a positive RSS limit and nonnegative growth limits")
    if any(x is not None and x < 1 for x in (args.max_p99_ms, args.min_requests_per_second)):
        parser.error("Use positive latency and throughput limits")
    if args.output.exists():
        parser.error("Choose a new output file")
    return args


def main():
    args = parse_args()
    args.output.parent.mkdir(exist_ok=True, parents=True)
    result = dict(schema=1, verified=False, settings=vars(args))
    try:
        bench(args, result)
        result["verified"] = True
    except Exception as error:
        result["failure"] = dict(category=getattr(error, "category", type(error).__name__), message=str(error))
        print(f"FAILED {result['failure']}", file=sys.stderr)
    with args.output.open("x", encoding="utf-8") as output:
        json.dump(result, output, default=str, indent=2)
        output.write("\n")
    return 0 if result["verified"] else 1


if __name__ == "__main__":
    sys.exit(main())
