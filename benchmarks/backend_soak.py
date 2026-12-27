"""Exercise one long-lived native StoreApi process per GC mode on loopback."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager, ExitStack
import ctypes
import hashlib
from http.client import HTTPException
import json
from math import ceil, isfinite
import os
from pathlib import Path
import platform
import re
import shutil
import sqlite3
from statistics import median
import subprocess
import sys
from tempfile import gettempdir, NamedTemporaryFile, TemporaryDirectory
from threading import Barrier, Event, Timer
from time import perf_counter, perf_counter_ns, process_time_ns, sleep

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from verify_soak import EXE, MIB, STATS, resident_bytes
from verify_store_api import client

if sys.platform == "darwin":
    # Match profile_now() exactly, including elapsed time during system sleep.
    # Python's mach_absolute_time clock has a different sleep policy.
    from functools import partial
    from time import CLOCK_MONOTONIC_RAW, clock_gettime_ns
    trace_clock = partial(clock_gettime_ns, CLOCK_MONOTONIC_RAW)
else:
    trace_clock = perf_counter_ns

HEALTH = {"ok": True}
STALE = {"error": "stale revision"}
SUMMARY_WAVES = 8
SQL_KINDS = {"read", "write", "begin", "commit", "control", "other"}
SQL_TAIL_LIMIT = 32


class Failure(RuntimeError):
    def __init__(self, category, message):
        self.category = category
        super().__init__(message)


def require(test, category, message):
    if not test:
        raise Failure(category, message)


def database_location(parent):
    """Identify a local Windows volume without exposing paths or UNC shares."""
    directory = Path(gettempdir()) if parent is None else parent
    drive = directory.resolve().drive.upper()
    return dict(custom=parent is not None, drive=drive if re.fullmatch("[A-Z]:", drive) else "")


def valid_database_location(value):
    """Replay may run on a different host."""
    return (isinstance(value, dict) and set(value) == {"custom", "drive"} and
            type(value["custom"]) is bool and isinstance(value["drive"], str) and
            (not value["drive"] or re.fullmatch("[A-Z]:", value["drive"]) is not None))


@contextmanager
def database_workspace(parent, default):
    """Own only the new child. The caller owns both the parent and default."""
    if parent is None:
        yield default
        return
    with TemporaryDirectory(dir=parent.resolve(strict=True), prefix="csxx-db-") as directory:
        yield Path(directory)


class Progress:
    """Publish one complete snapshot. Never claim a file left by a previous run."""

    def __init__(self, path):
        self.path = path
        self.previous = None
        self.started = perf_counter()
        self.latest = dict(schema=1, state="running", phase="build")
        self.publish()

    def publish(self, **fields):
        if not self.path:
            return
        self.latest.update(fields, elapsed_seconds=perf_counter() - self.started)
        payload = (json.dumps(self.latest, allow_nan=False) + "\n").encode()
        self.path.parent.mkdir(parents=True, exist_ok=True)
        # Use the same directory for an atomic rename. The initial link is
        # exclusive even if two runners passed the CLI check simultaneously.
        tmp = NamedTemporaryFile(dir=self.path.parent, delete=False)
        try:
            with tmp:
                tmp.write(payload)
            if self.previous is None:
                os.link(tmp.name, self.path)
            else:
                require(not self.path.is_symlink() and self.path.is_file() and
                        self.path.stat().st_size == len(self.previous) and self.path.read_bytes() == self.previous,
                        "progress", "Progress file changed outside this run")
                os.replace(tmp.name, self.path)
            self.previous = payload
        finally:
            Path(tmp.name).unlink(missing_ok=True)


@contextmanager
def deadline(proc, seconds):
    """Bound each native process even when a socket read or wave is stalled."""
    if seconds is None:
        yield
        return
    expired = Event()

    def stop():
        if proc.poll() is None:
            expired.set()
            proc.kill()

    timer = Timer(seconds, stop)
    timer.start()
    try:
        yield
    finally:
        timer.cancel()
        timer.join()
        require(not expired.is_set(), "deadline", f"Native server exceeded {seconds}s deadline")


def disk_sizes(db, args, disk):
    try:
        wal = db.with_name(db.name + "-wal").stat().st_size
    except FileNotFoundError:
        wal = 0
    sizes = {"db_bytes": db.stat().st_size, "wal_bytes": wal}
    for key, value in sizes.items():
        record = disk.setdefault(key, dict(initial=value, peak=value))
        record["peak"] = max(record["peak"], value)
        record["max_growth"] = record["peak"] - record["initial"]
    if args.max_wal_mib is not None:
        require(wal <= args.max_wal_mib * MIB, "wal", f"WAL outside budget at {wal} bytes")
    return sizes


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


def sample(result, pid, start, phase, args, db, waves=0):
    rss = resident_bytes(pid)
    handles = handle_count(pid)
    samples = result["samples"]
    samples.append(dict(phase=phase, seconds=perf_counter() - start, rss_bytes=rss,
                        handles=handles, waves=waves, **disk_sizes(db, args, result["disk"])))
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
def serve(exe, db, budget, args, mode, result, profile=None, trace=None, *, service_work=None):
    env = {k: v for k, v in os.environ.items() if not k.startswith("CSXX_")}
    env.update(CSXX_WORKERS=str(args.workers), CSXX_GC_STRESS=str(int(mode == "stress")),
               CSXX_GC_STATS="1")
    if profile:
        env.update(CSXX_GC_PROFILE=str(profile), CSXX_GC_PROFILE_MODE="summary")
    if trace:
        env["CSXX_SQLITE_TAIL"] = "1"
    if args.process_reuse_bytes is not None:
        env["CSXX_GC_PROCESS_REUSE_BYTES"] = str(args.process_reuse_bytes)
    work = db.parent if service_work is None else service_work
    out, err = work / (db.stem + ".out"), work / (db.stem + ".err")
    cmd = [exe, db, "0", str(budget), str(args.slots)]
    if getattr(args, "passive_checkpoint", False):
        cmd.append("--passive-checkpoint")
    with out.open("wb") as stdout, err.open("wb") as stderr, ExitStack() as guard:
        proc = subprocess.Popen(cmd, env=env, cwd=work, stdout=stdout, stderr=stderr)
        try:
            guard.enter_context(deadline(proc, args.deadline_seconds))
            startup = perf_counter() + 20
            while not (banner := out.read_bytes()).endswith(b"\n"):
                if proc.poll() is not None or perf_counter() >= startup:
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
            if trace and code == 0:
                message, marker, report = message.partition("\nCSharpX SQLite: ")
                require(marker and len(report) < 16384, "sqlite", "Missing or oversized SQLite trace")
                trace.report = json.loads(report)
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
    def __init__(self, port, clock=perf_counter_ns):
        self.conn = client(port)
        self.clock = clock
        self.count = 0
        self.timings = []

    def close(self):
        self.conn.close()

    def send(self, verb, path, expected, body=None, *, last=False):
        if isinstance(body, dict):
            body = json.dumps(body, ensure_ascii=False).encode("utf-8")
        previous = self.conn.sock
        begin = self.clock()
        try:
            self.conn.request(verb, path, body, {"Content-Type": "application/json"})
            response = self.conn.getresponse()
            payload = response.read()
        except TimeoutError as exc:
            raise Failure("timeout", f"{verb} {path} timed out") from exc
        except (OSError, HTTPException) as exc:
            raise Failure("transport", f"{verb} {path} failed with {exc}") from exc
        end = self.clock()
        us = ceil((end - begin) / 1000)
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
        self.timings.append((status, us, begin, end))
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


def upper_us(us):
    # The 20 second request deadline bounds each histogram, even for day runs.
    return us if us <= 10000 else ceil(us / 1000) * 1000


def nearest_rank(ordered, count, per_mille):
    rank = (count * per_mille + 999) // 1000
    for us, frequency in ordered:
        rank -= frequency
        if rank <= 0:
            return us
    raise Failure("accounting", "Incomplete latency histogram")


def tail(ordered, count):
    return dict(requests=count, max_us=ordered[-1][0],
                over_100ms=sum(n for us, n in ordered if us > 100_000),
                p99_us=nearest_rank(ordered, count, 990), p999_us=nearest_rank(ordered, count, 999))


class Window:
    # The first eight phases run concurrently per client. The coordinator
    # issues the last two sequentially only after all clients have returned.
    phases = ("race", "create", "read", "update", "stale", "delete", "missing",
              "invalid", "survivor", "health")

    def __init__(self, first, trace=None):
        self.first = first
        self.trace = trace
        if trace:
            self.peaks = {}
            self.start = None
        self.histograms = [Counter() for _ in self.phases]
        self.slow = self.dispatch = self.skew = self.gap = self.probe_gap = 0
        self.work = self.longest = 0.0

    def record(self, batches, start, work, period):
        self.work += work
        self.longest = max(self.longest, work)
        self.slow += work > period
        earliest = latest = None
        last = 0
        for index, rows in enumerate(batches):
            require(len(rows) == (10 if index == 0 else 8), "accounting", "Incomplete client wave")
            if index == 0:
                earliest = latest = rows[0][2]
            else:
                earliest = min(earliest, rows[0][2])
                latest = max(latest, rows[0][2])
            last = max(last, rows[7][3])
            for i, (_, us, begin, end) in enumerate(rows):
                self.histograms[i][upper_us(us)] += 1
                if self.trace:
                    name = self.phases[i]
                    if name not in self.peaks or end - begin > self.peaks[name][0]:
                        self.peaks[name] = (end - begin, begin, end)
                if 0 < i < 8:
                    self.gap = max(self.gap, begin - rows[i - 1][3])
        probes = batches[0]
        if self.trace:
            if self.start is None:
                self.start = start
            self.end = probes[9][3]
        self.dispatch = max(self.dispatch, earliest - start)
        self.skew = max(self.skew, latest - earliest)
        self.probe_gap = max(self.probe_gap, probes[8][2] - last, probes[9][2] - probes[8][3])

    def finish(self, clients, done):
        waves = done - self.first + 1
        combined, phases = Counter(), {}
        for i, (name, histogram) in enumerate(zip(self.phases, self.histograms)):
            count = waves * (clients if i < 8 else 1)
            require(sum(histogram.values()) == count, "accounting", f"Missing {name} timings")
            phases[name] = tail(sorted(histogram.items()), count)
            combined.update(histogram)
        if self.trace:
            self.trace.spans.append((self.start, self.end, self.peaks))
        return dict(first_wave=self.first, last_wave=done, slow_waves=self.slow,
                    work_seconds=self.work, max_work_seconds=self.longest,
                    max_dispatch_us=ceil(self.dispatch / 1000), max_start_skew_us=ceil(self.skew / 1000),
                    max_client_gap_us=ceil(self.gap / 1000), max_probe_gap_us=ceil(self.probe_gap / 1000),
                    phases=phases, **tail(sorted(combined.items()), waves * (8 * clients + 2)))


def metrics(timings, statuses, elapsed, clients, waves):
    expected = {200: 2 * clients + 3, 201: clients, 204: clients,
                400: clients, 404: clients, 409: 2 * clients - 1}
    require(statuses == {k: v * waves for k, v in expected.items()}, "accounting", "Status mix changed")
    count = sum(statuses.values())
    require(sum(timings.values()) == count, "accounting", "Missing latency samples")
    ordered = sorted(timings.items())
    return dict(seconds=elapsed, statuses=dict(statuses),
                requests_per_second=count / elapsed,
                success_per_second=sum(n for code, n in statuses.items() if code < 300) / elapsed,
                latency_upper_us=ordered, p50_us=nearest_rank(ordered, count, 500),
                p95_us=nearest_rank(ordered, count, 950), **tail(ordered, count))


def load(args, pool, clients, pid, result, summary, start, db, progress, trace=None):
    per_second = args.waves_per_second
    warmup = 0 if summary else args.warmup_seconds * per_second
    waves = SUMMARY_WAVES if summary else args.seconds * per_second
    samples = result["samples"] = []
    disk = result["disk"] = {}
    if not summary:
        sample(result, pid, start, "ready", args, db)
        progress.publish(phase="ready", sample=samples[-1])
    clients[0].send("POST", "/notes", {201: dict(id=1, text="seed", revision=1)}, {"text": "seed"})
    if trace:
        trace.seed = clients[0].timings[0][2:]
    clients[0].timings.clear()
    timings, statuses, writes = Counter(), Counter(), Counter()
    # At most 600 intervals, normally once per second. Short smokes need
    # enough observations for a rolling median too.
    every = max(ceil(waves / 600), min(per_second, waves // 6))
    period = 0 if summary else 1 / per_second
    late = 0
    windows = []
    if not summary:
        result["windows"] = windows
    window = Window(1, trace)
    heartbeat = perf_counter() + 10
    for i in range(warmup + waves):
        if i == warmup:
            if not summary:
                sample(result, pid, start, "warm", args, db)
                progress.publish(phase="warm", sample=samples[-1])
            cpu_start = process_time_ns()
            window_start = begin = perf_counter()
        tick = perf_counter()
        dispatch = trace_clock() if trace else perf_counter_ns()
        survivor = wave(pool, clients, i)
        done = i + 1 - warmup
        take_sample = not summary and done > 0 and (done % every == 0 or done == waves)
        if args.max_wal_mib is not None and not take_sample:
            disk_sizes(db, args, disk)
        batches = []
        for c in clients:
            if i >= warmup:
                for phase, (status, us, _, _) in enumerate(c.timings):
                    statuses[status] += 1
                    bucket = upper_us(us)
                    timings[bucket] += 1
                    # Include the winner of the shared revision race, inserts,
                    # updates and deletes. Failed attempts remain in totals.
                    if phase in (0, 1, 3, 5) and status < 300:
                        writes[bucket] += 1
                batches.append(c.timings)
            c.timings = []
        if not summary and done > 0:
            work = perf_counter() - tick
            late += work > period
            # Keep window diagnostics outside the original late-wave check.
            window.record(batches, dispatch, work, period)
        if take_sample:
            sample(result, pid, start, "load", args, db, done)
            snapshot = window.finish(len(clients), done)
            window = Window(done + 1, trace)
        if not summary and (take_sample or (progress.path and perf_counter() >= heartbeat)):
            progress.publish(phase="load" if done > 0 else "warmup", sample=samples[-1],
                             completed_waves=max(done, 0), warmup_waves=min(i + 1, warmup),
                             checked_requests=sum(statuses.values()))
            heartbeat = perf_counter() + 10
        if period:
            sleep(max(0, tick + period - perf_counter()))
        if take_sample:
            end = perf_counter()
            cpu_end = process_time_ns()
            windows.append(dict(snapshot, seconds=end - window_start, client_cpu_ns=cpu_end - cpu_start))
            window_start, cpu_start = end, cpu_end
    stats = metrics(timings, statuses, (perf_counter() if summary else end) - begin, len(clients), waves)
    if not summary:
        write_count = waves * (1 + 3 * len(clients))
        require(sum(writes.values()) == write_count, "accounting", "Missing successful write timings")
        ordered = sorted(writes.items())
        stats["writes"] = dict(latency_upper_us=ordered, **tail(ordered, write_count))
        require(len(windows) <= 600 and sum(w["requests"] for w in windows) == stats["requests"] and
                sum(w["over_100ms"] for w in windows) == stats["over_100ms"] and
                sum(w["slow_waves"] for w in windows) == late and
                max(w["max_us"] for w in windows) == stats["max_us"],
                "accounting", "Latency windows did not balance")
        result["diagnostic_load" if args.profile_load else "load"] = stats
        result.update(slow_waves=late, warmup_requests=warmup * (8 * len(clients) + 2),
                      connections=sum(ceil(c.count / 1000) for c in clients))
    return survivor


def check_timing_limits(args, runs):
    """Apply caller budgets after all modes have drained and passed their restart audits."""
    limits = (("p99_us", args.max_write_p99_ms), ("p999_us", args.max_write_p999_ms))
    require(all(v is None or (isfinite(v) and v > 0) for _, v in limits),
            "settings", "Write latency limits must be finite and positive")
    if not (args.max_p99_ms or args.min_requests_per_second or any(v is not None for _, v in limits)):
        return
    modes = ["normal", "stress"] if args.gc == "both" else [args.gc]
    timed = [r for r in runs if r["workload"] == "load" and not r["profiled"]]
    require([r["mode"] for r in timed] == modes, "accounting", "Missing timed GC mode")
    latency, throughput = [], []
    for row in timed:
        mode, load = row["mode"], row.get("load", {})
        writes = load.get("writes", {})
        for key, limit in limits:
            if limit is None:
                continue
            value = writes.get(key)
            require(writes.get("requests") == args.seconds * args.waves_per_second * (1 + 3 * args.clients)
                    and type(value) is int and value >= 0, "accounting", f"Missing {mode} write {key}")
            if value / 1000 > limit:
                latency.append(f"{mode} write {key} upper bound {value} us exceeds {limit} ms")
        if args.max_p99_ms and load["p99_us"] > args.max_p99_ms * 1000:
            latency.append(f"{mode} p99 exceeded budget")
        if args.min_requests_per_second and load["requests_per_second"] < args.min_requests_per_second:
            throughput.append(f"{mode} checked request rate below budget")
    if latency or throughput:
        raise Failure("latency" if latency else "throughput", ", ".join(latency + throughput))


def check_summary(report, mode, process_limit=None):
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
    if process_limit is not None or "process_reuse_limit_bytes" in report:
        limit = 0 if mode == "stress" else process_limit
        peak = report.get("peak_process_retained_bytes")
        denied = report.get("process_reuse_denied_bytes")
        require(report.get("process_reuse_limit_bytes") == limit and type(peak) is int and
                type(denied) is int and denied >= 0 and (mode != "stress" or denied == 0) and
                report["max_retained_bytes"] <= peak and (limit is None or peak <= limit) and
                report.get("final_process_retained_bytes") == 0,
                "gc", "Invalid aggregate reuse budget, peak or final reservation")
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


def sqlite_groups(report):
    groups = report.get("sqlite")
    require(isinstance(groups, dict) and set(groups) == SQL_KINDS,
            "sqlite", "Missing SQL summary")
    for name, group in groups.items():
        h = group["duration_ns"]
        bounds, counts = h["upper_bounds"], h["counts"]
        calls, hits, total = group["calls"], group["cache_hits"], group["total_ns"]
        require(bounds == report["pause_ns"]["upper_bounds"] and len(counts) == len(bounds) and
                all(type(n) is int and n >= 0 for n in [calls, hits, total, h["max"], *counts]) and
                calls == sum(counts) and hits <= calls, "sqlite", f"Invalid {name} counts")
        last = max((i for i, count in enumerate(counts) if count), default=0)
        require((bounds[last - 1] if last else -1) < h["max"] <= bounds[last] and
                h["max"] <= total <= calls * h["max"], "sqlite", f"Invalid {name} duration")
    return groups


def check_sqlite_counts(groups, clients, waves):
    # Include the seed and warmup, as the SQL counters span the process.
    # Each rejected conditional write issues a revision lookup. The writer
    # makes a savepoint and releases it for each additional grouped change.
    writes = 1 + 5 * clients * waves
    begins = groups["begin"]["calls"]
    require(ceil(writes / 16) <= begins <= writes and groups["commit"]["calls"] == begins and
            groups["control"]["calls"] == 2 * (writes - begins) and
            groups["read"]["calls"] == 4 * clients * waves and groups["write"]["calls"] == writes,
            "sqlite", "Statement totals did not match verified waves")


def covered_ns(intervals):
    """Measure the union so concurrent reader and writer calls count once."""
    total = end = 0
    for a, b in sorted(intervals):
        total += max(0, b - max(a, end))
        end = max(end, b)
    return total


def valid_sql_kinds(groups):
    """The trace may contain a separate group for explicit PASSIVE maintenance."""
    return isinstance(groups, dict) and set(groups) in (SQL_KINDS, SQL_KINDS | {"checkpoint"})


def validate_transactions(groups):
    """One StoreApi writer owns all committed groups, even on different workers."""
    committed = groups["commit"]
    remaining = groups["write"]["calls"]
    last_end = groups["begin"]["first_ns"]
    for start, duration, begin, count in sorted(committed["slowest"], key=lambda row: row[2]):
        require(0 < last_end <= begin <= start and 1 <= count <= 16,
                "sqlite", "Invalid or overlapping writer transactions")
        remaining -= count
        last_end = start + duration
    unseen = committed["calls"] - len(committed["slowest"])
    require(unseen <= remaining <= 16 * unseen,
            "sqlite", "Retained transactions disagree with the number of writes")


class SqliteTrace:
    """Join bounded server intervals to the same process's client workload."""

    def __init__(self):
        self.spans = []
        self.seed = self.report = None

    @staticmethod
    def validate(name, group):
        fields = {"calls", "first_ns", "total_ns", "over_100ms"}
        require(isinstance(group, dict) and set(group) == fields | {"slowest"} and
                all(type(group[k]) is int and group[k] >= 0 for k in fields),
                "sqlite", f"Invalid {name} trace counters")
        calls, rows = group["calls"], group["slowest"]
        width = 4 if name == "commit" else 2
        require(isinstance(rows, list) and len(rows) == min(calls, SQL_TAIL_LIMIT) and
                bool(group["first_ns"]) == bool(calls) and
                all(isinstance(row, list) and len(row) == width and
                    all(type(n) is int and n >= 0 for n in row) and row[0] >= group["first_ns"]
                    for row in rows), "sqlite", f"Invalid {name} trace intervals")
        durations = [row[1] for row in rows]
        extra = calls - len(rows)
        maximum = sum(durations) + (extra * durations[-1] if extra else 0)
        require(durations == sorted(durations, reverse=True) and
                sum(durations) <= group["total_ns"] <= maximum and group["over_100ms"] <= calls and
                sum(d > 100_000_000 for d in durations) == min(group["over_100ms"], len(rows)),
                "sqlite", f"Invalid {name} trace durations")

    def correlate(self, windows, clients, waves):
        require(isinstance(self.report, dict) and set(self.report) == {"schema", "groups"} and
                self.report["schema"] == 1 and valid_sql_kinds(self.report["groups"]) and
                len(self.spans) == len(windows) > 0, "sqlite", "Incomplete SQLite trace")
        groups = self.report["groups"]
        for name, group in groups.items():
            self.validate(name, group)
        check_sqlite_counts(groups, clients, waves)
        validate_transactions(groups)
        # No concurrent requests during the seed. Fail closed if the child
        # clock has a different origin, scale or suspend behavior.
        a, b = self.seed
        require(a <= groups["begin"]["first_ns"] <= groups["write"]["first_ns"] <=
                groups["commit"]["first_ns"] <= b <= self.spans[0][0],
                "sqlite", "Native and client clocks disagree on the seed request")
        origin = self.spans[0][0]
        overlap = [[] for _ in windows]
        maintenance = [[] for _ in windows]
        result = {}
        for name, group in groups.items():
            retained = []
            result[name] = dict(calls=group["calls"], total_ns=group["total_ns"],
                                over_100ms=group["over_100ms"], slowest=retained)
            for start, duration, *batch in group["slowest"]:
                end = start + duration
                sample = dict(offset_ns=start - origin, duration_ns=duration,
                              window_first_wave=None, overlapping_phase_peaks=[])
                retained.append(sample)
                if name == "commit":
                    begin, writes = batch
                    sample.update(before_commit_ns=start - begin, writes=writes)
                if start < origin and end <= origin:
                    continue  # Initialization, seed and warmup are outside measured traffic.
                if name == "checkpoint":
                    # A checkpoint runs on a separate connection and may cross
                    # a sample boundary or drain after the final response.
                    for i, (lo, hi, peaks) in enumerate(self.spans):
                        if lo <= start < hi:
                            sample["window_first_wave"] = windows[i]["first_wave"]
                        _, a, b = peaks[max(peaks, key=peaks.get)]
                        if min(end, b) > max(start, a):
                            maintenance[i].append((max(a, start), min(b, end)))
                    continue
                index = next((i for i, (lo, hi, _) in enumerate(self.spans) if lo <= start and end <= hi), None)
                require(index is not None, "sqlite", "Native call outside measured windows")
                lo, _, peaks = self.spans[index]
                if name == "commit":
                    require(begin >= lo, "sqlite", "Transaction crosses a measured window")
                sample["window_first_wave"] = windows[index]["first_wave"]
                peak = max(peaks, key=peaks.get)
                for phase, (_, a, b) in peaks.items():
                    if min(end, b) > max(start, a):
                        sample["overlapping_phase_peaks"].append(phase)
                        if phase == peak:
                            overlap[index].append((max(a, start), min(b, end), name))
        for window, (_, _, peaks), calls in zip(windows, self.spans, overlap):
            peak = max(peaks, key=peaks.get)
            commits = [(a, b) for a, b, k in calls if k == "commit"]
            window["sqlite_tail"] = dict(peak_phase=peak, request_ns=peaks[peak][0],
                                         request_offset_ns=peaks[peak][1] - origin,
                                         retained_overlap_ns=covered_ns((a, b) for a, b, _ in calls),
                                         retained_commits=len(commits), commit_overlap_ns=covered_ns(commits))
        if "checkpoint" in groups:
            for window, intervals in zip(windows, maintenance):
                window["sqlite_tail"]["checkpoint_overlap_ns"] = covered_ns(intervals)
        return dict(schema=1, limit_per_kind=SQL_TAIL_LIMIT, groups=result)


def check_sqlite_profile(report, clients, waves):
    groups = sqlite_groups(report)
    check_sqlite_counts(groups, clients, waves)
    for name, templates in (("read", 2), ("write", 3), ("begin", 1), ("commit", 1), ("control", 2)):
        group = groups[name]
        require(group["cache_hits"] == max(0, group["calls"] - templates),
                "sqlite", f"Unexpected {name} statement reuse")


def run(args, exe, mode, result, progress, summary=False, *, db_root=None):
    workload = "summary" if summary else "profile-load" if args.profile_load else "load"
    result.update(mode=mode, profiled=summary or args.profile_load, workload=workload)
    db = (exe.parent if db_root is None else db_root) / f"{mode}-{summary}.db"
    profile = exe.parent / f"{db.stem}.json" if result["profiled"] else None
    trace = SqliteTrace() if args.sqlite_tail and not summary else None
    waves = SUMMARY_WAVES if summary else (args.seconds + args.warmup_seconds) * args.waves_per_second
    budget = waves * (8 * args.clients + 2) + 2
    progress.publish(mode=mode, workload=workload, phase="start", sample=None,
                     target_waves=SUMMARY_WAVES if summary else args.seconds * args.waves_per_second,
                     completed_waves=0, checked_requests=0, warmup_waves=0)
    start = perf_counter()
    with serve(exe, db, budget, args, mode, result, profile, trace, service_work=exe.parent) as (pid, port):
        with ExitStack() as stack, ThreadPoolExecutor(args.clients) as pool:
            clock = trace_clock if trace else perf_counter_ns
            clients = [stack.enter_context(closing(Session(port, clock))) for _ in range(args.clients)]
            survivor = load(args, pool, clients, pid, result, summary, start, db, progress, trace)
        if not summary:
            sleep(0.25 if args.smoke else 2)
            samples = result["samples"]
            sample(result, pid, start, "idle", args, db, args.seconds * args.waves_per_second)
            progress.publish(phase="idle", sample=samples[-1])
            result["memory"] = check_growth(samples, args)
            for key, value in result["disk"].items():
                value["idle"] = samples[-1][key]
        else:
            progress.publish(phase="drain", completed_waves=waves, checked_requests=budget - 2)
        with closing(Session(port)) as probe:
            probe.send("GET", "/health", {200: HEALTH}, last=True)
    result["process_seconds"] = perf_counter() - start
    if trace:
        result["sqlite_tail"] = trace.correlate(result["windows"], args.clients, waves)
    gc = result["gc_stats"]
    require(gc["collections"] > 0 and gc["reclaimed_bytes"] > 0 and
            gc["peak_bytes"] >= gc["heap_bytes"], "gc", "Missing or inconsistent main-heap collections")
    if profile:
        result["profile_bytes"] = profile.stat().st_size
        require(0 < result["profile_bytes"] <= 65536, "gc", "Empty or oversized GC summary")
        result["gc_summary"] = json.loads(profile.read_bytes())
        check_summary(result["gc_summary"], mode, args.process_reuse_bytes)
        if args.check_sqlite_profile:
            check_sqlite_profile(result["gc_summary"], args.clients, waves)
    if not summary:
        # Check persisted state through a new process, then independently
        # inspect every remaining row and the auto-increment high water mark.
        progress.publish(phase="restart")
        restart = result["restart"] = {}
        with serve(exe, db, 2, args, mode, restart, service_work=exe.parent) as (_, port), \
             closing(Session(port)) as probe:
            probe.send("GET", "/notes/1", {200: survivor})
            probe.send("GET", "/health", {200: HEALTH}, last=True)
    with closing(sqlite3.connect(db)) as sql:
        require(sql.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "sqlite", "Integrity check failed")
        rows = sql.execute("SELECT id, text, revision FROM notes LIMIT 2").fetchall()
        require(rows == [(1, survivor["text"], survivor["revision"])], "sqlite", "Wrong persisted notes")
        seq = sql.execute("SELECT seq FROM sqlite_sequence WHERE name='notes'").fetchone()
        require(seq == (1 + args.clients * waves,), "sqlite", "Wrong committed note count")
        result["sqlite"] = dict(integrity="ok", survivor=survivor, sequence=seq[0])
    progress.publish(phase="checked")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def bench(args, result, progress):
    compiler = args.compiler.resolve()
    result.update(platform=platform.platform(), python=platform.python_version(),
                  compiler=subprocess.check_output([compiler, "--version"], text=True, timeout=20).strip(),
                  compiler_sha256=digest(compiler), runner_sha256=digest(Path(__file__)))
    with TemporaryDirectory(prefix="CSharpX backend soak ") as directory:
        work = Path(directory).resolve()
        hashes = {}
        for project in ("StoreApi", "CSharpX.Routing"):
            source = args.store_project if project == "StoreApi" and args.store_project else args.examples / project
            shutil.copytree(source, work / project, ignore=shutil.ignore_patterns("bin", "obj"))
            for path in sorted((work / project).glob("*.csxx*")):
                hashes[path.relative_to(work).as_posix()] = digest(path)
        subprocess.run([compiler, "build", work / "StoreApi", "--release"], cwd=work, timeout=120, check=True)
        exe = work / "StoreApi/bin/Release" / ("StoreApi" + EXE)
        result.update(binary_sha256=digest(exe), sources_sha256=hashes, runs=[])
        modes = ("normal", "stress") if args.gc == "both" else (args.gc,)
        for summary in ([False, True] if args.summary else [False]):
            for mode in modes:
                print(f"Running {mode} GC, summary={summary}, profile_load={args.profile_load}", flush=True)
                current = {}
                result["runs"].append(current)
                with database_workspace(args.database_dir, exe.parent) as db_root:
                    run(args, exe, mode, current, progress, summary, db_root=db_root)
                if args.profile_load:
                    print(f"Profiled {current['diagnostic_load']['requests']} checked requests, "
                          f"{current['profile_bytes']} GC summary bytes", flush=True)
                elif not summary:
                    data = current["load"]
                    print(f"{data['requests']} checked requests, {data['requests_per_second']:.2f}/s, "
                          f"p99 <= {data['p99_us']} us, sampled RSS peak "
                          f"{current['memory']['rss_bytes']['peak'] / MIB:.2f} MiB", flush=True)


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release" / ("csxx" + EXE))
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--examples", type=Path, default=ROOT / "examples",
                        help="Use StoreApi and CSharpX.Routing from an extracted SDK")
    parser.add_argument("--database-dir", type=Path,
                        help="Create a private database subdirectory under this existing directory")
    parser.add_argument("--store-project", type=Path,
                        help="Use another StoreApi project with this checkout's routing library")
    parser.add_argument("--smoke", action="store_true", help="Use a short, fixed CI workload")
    parser.add_argument("--progress", type=Path, help="Publish an atomic status snapshot at a fresh path")
    profiles = parser.add_mutually_exclusive_group()
    profiles.add_argument("--summary", action="store_true", help="Also check schema 2 GC summaries (0.26+)")
    profiles.add_argument("--profile-load", action="store_true", help="Profile the entire paced load instead of timing it")
    parser.add_argument("--check-sqlite-profile", action="store_true",
                        help="Check SQL command counts, durations and statement reuse on profiled processes")
    parser.add_argument("--passive-checkpoint", action="store_true",
                        help="Run StoreApi with bounded background WAL maintenance")
    parser.add_argument("--sqlite-tail", action="store_true",
                        help="Correlate bounded native SQLite intervals with paced load windows (0.29+)")
    parser.add_argument("--process-reuse-bytes", type=int, help="Set the process-wide GC free-list budget")
    parser.add_argument("--deadline-seconds", type=int, help="Wall clock limit per native server process")
    parser.add_argument("--max-wal-mib", type=int, help="Fail when the SQLite WAL exceeds this limit")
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
    parser.add_argument("--max-write-p99-ms", type=float, help="Successful write P99 ceiling in each timed mode")
    parser.add_argument("--max-write-p999-ms", type=float, help="Successful write P99.9 ceiling in each timed mode")
    parser.add_argument("--min-requests-per-second", type=int, help="Optional measured request rate floor")
    args = parser.parse_args(argv)
    if args.database_dir is not None and not args.database_dir.is_dir():
        parser.error("--database-dir must name an existing directory")
    if args.store_project and not (args.store_project / "StoreApi.csxxproj").is_file():
        parser.error("--store-project must name a directory containing StoreApi.csxxproj")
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
    limits = (args.max_write_p99_ms, args.max_write_p999_ms)
    if any(x is not None and (not isfinite(x) or x <= 0) for x in limits):
        parser.error("Write latency limits must be finite and positive")
    if args.profile_load and (args.max_p99_ms or args.min_requests_per_second or any(limits)):
        parser.error("Use timing gates only with unprofiled load")
    if args.profile_load and args.sqlite_tail:
        parser.error("Use --sqlite-tail separately from --profile-load")
    if args.check_sqlite_profile and not (args.profile_load or args.summary):
        parser.error("Use --check-sqlite-profile with --profile-load or --summary")
    if args.process_reuse_bytes is not None and not 0 <= args.process_reuse_bytes <= 16777216:
        parser.error("Use 0..16777216 bytes for the process reuse limit")
    if args.deadline_seconds is not None and not 1 <= args.deadline_seconds <= 604800:
        parser.error("Use 1..604800 seconds for the per-process deadline")
    if args.max_wal_mib is not None and args.max_wal_mib < 1:
        parser.error("Use a positive WAL limit")
    for path in (args.output, args.progress):
        if path and (path.exists() or path.is_symlink()):
            parser.error(f"Choose a new file for {path}")
    if args.progress:
        a, b = args.output.resolve(), args.progress.resolve()
        if a == b or a in b.parents or b in a.parents:
            parser.error("Choose distinct output and progress files")
    return args


def main():
    args = parse_args()
    args.output.parent.mkdir(exist_ok=True, parents=True)
    # Reports may be published even on failure. Other paths (for example
    # --output) may also be under the selected database parent.
    settings = {k: v.name if args.database_dir is not None and isinstance(v, Path) else v
                for k, v in vars(args).items() if k != "database_dir"}
    result = dict(schema=1, verified=False, settings=settings, database_location=database_location(args.database_dir))
    progress = None
    try:
        progress = Progress(args.progress)
        bench(args, result, progress)
        check_timing_limits(args, result["runs"])
        result["verified"] = True
    except (Exception, KeyboardInterrupt) as error:
        category = getattr(error, "category", type(error).__name__)
        # File and process errors can contain the full database path.
        safe = args.database_dir is None or category in ("latency", "throughput")
        result["failure"] = dict(category=category, message=str(error) if safe else category)
        print(f"FAILED {result['failure']}", file=sys.stderr)
    with args.output.open("x", encoding="utf-8") as output:
        json.dump(result, output, default=str, indent=2)
        output.write("\n")
    if progress:
        if result["verified"]:
            progress.publish(state="verified", phase="complete")
        elif result["failure"]["category"] != "progress":
            progress.publish(state="failed", failure=result["failure"]["category"])
    return 0 if result["verified"] else 1


if __name__ == "__main__":
    sys.exit(main())
