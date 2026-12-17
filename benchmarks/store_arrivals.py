"""Offer fixed-rate POSTs to an isolated native StoreApi and audit every acknowledgment."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, ExitStack
import hashlib
import json
from math import isfinite
from pathlib import Path
import platform
from queue import Full, Queue
import re
import shutil
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Barrier
from time import sleep
from typing import NamedTuple

import backend_soak as backend
import store_compare
from backend_soak import ROOT, digest, require, trace_clock
from store_compare import distribution

NS = 1_000_000_000
FLAGS = ["--release", "--no-cache"]
# The schema 1 drivers at 1f771df and 7fbcc69 both predate the Darwin
# clock change. Keep their original backend pinned for offline replay.
LEGACY_BACKEND = "544416083e94f7979e8fe031c243bf79fe0852068092090fe4e5997069c4f28c"
SERIES_RUNNER = "7eb9b2da737372e2ae9953e121ba9d5235841493aaa09a7f6aac5b0eda0958a3"
LEGACY_RUNNER = "ddeb6ebed0743ce112120845c389925620d74a0cc542ad18e9dd95a281f68e0f"
GATES = {"max_p99_ms": ("scheduled", "p99_ms"), "max_p999_ms": ("scheduled", "p999_ms"),
         "max_dispatch_p99_ms": ("dispatch_lag", "p99_ms")}


class Row(NamedTuple):
    due_ns: int
    release_ns: int
    issue_ns: int | None = None
    end_ns: int | None = None
    client: int | None = None
    result: str = "dropped"
    note_id: int | None = None


def schedule(pending, rows, rate, clock=trace_clock, pause=sleep):
    """One epoch. Never block on a client, shift a deadline or retry an arrival."""
    epoch = clock()
    for index in range(len(rows)):
        due = index * NS // rate
        while (now := clock() - epoch) < due:
            pause((due - now) / NS)
        try:
            pending.put_nowait((index, due, now, epoch))
        except Full:
            rows[index] = Row(due, now)
    return epoch


def note(index):
    return f"scheduled write {index} '★'"


def payload(index):
    return json.dumps({"text": note(index)}, ensure_ascii=False).encode()


def traffic(port, config, bodies):
    pending = Queue(config["backlog"])
    rows = [None] * len(bodies)
    ready = Barrier(config["clients"] + 1, timeout=30)

    def consume(index, session):
        ready.wait()
        while (job := pending.get()) is not None:
            i, due, released, epoch = job
            # Retire idle sockets before the service's 15 second idle limit.
            if session.timings and trace_clock() - session.timings[-1][3] > 10 * NS:
                session.close()
                session.count = 0
                session.timings.clear()
            start = trace_clock()
            try:
                _, reply = session.send("POST", "/notes", {201: dict(text=note(i), revision=1)}, bodies[i])
                _, _, begin, end = session.timings[-1]
                rows[i] = Row(due, released, begin - epoch, end - epoch, index, "ok", reply["id"])
            except backend.Failure as exc:
                rows[i] = Row(due, released, start - epoch, trace_clock() - epoch, index, exc.category)
                session.close()
                session.count = 0
                session.timings.clear()

    with ExitStack() as stack:
        clients = [stack.enter_context(closing(backend.Session(port, trace_clock)))
                   for _ in range(config["clients"])]
        # Serialized warmup gives known IDs and an isolated clock calibration.
        for i, session in enumerate(clients, 1):
            session.send("POST", "/notes", {201: dict(id=i, text=note(-i), revision=1)}, payload(-i))
        seed = clients[0].timings[0][2:]
        with ThreadPoolExecutor(len(clients)) as pool:
            jobs = [pool.submit(consume, i, client) for i, client in enumerate(clients)]
            ready.wait()
            try:
                epoch = schedule(pending, rows, config["rate"])
            finally:
                for _ in jobs:
                    pending.put(None, timeout=30)
            for job in jobs:
                job.result()
    return rows, seed, epoch


def audit(db, clients, rows):
    expected = [(i, note(-i), 1) for i in range(1, clients + 1)]
    expected.extend(sorted((r.note_id, note(i), 1) for i, r in enumerate(rows) if r.result == "ok"))
    with closing(sqlite3.connect(db)) as sql:
        require(sql.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "sqlite", "Integrity check failed")
        require(sql.execute("SELECT id,text,revision FROM notes ORDER BY id").fetchall() == expected and
                sql.execute("SELECT seq FROM sqlite_sequence WHERE name='notes'").fetchone() == (len(expected),),
                "sqlite", "Committed rows or IDs disagree with acknowledgments")
    return dict(integrity="ok", rows=len(expected))


def overlap(trace, seed, epoch, rows, writes):
    """Compare measured HTTP spans to retained server intervals on the same clock."""
    groups = trace["groups"]
    require(trace["schema"] == 1 and backend.valid_sql_kinds(groups), "sqlite", "Bad SQLite trace")
    for key, group in groups.items():
        backend.SqliteTrace.validate(key, group)
    commit = groups["commit"]
    calls = commit["calls"]
    require(seed[0] <= groups["begin"]["first_ns"] <= groups["write"]["first_ns"] <=
            commit["first_ns"] <= seed[1] <= epoch, "sqlite", "Seed clocks disagree")
    require(groups["begin"]["calls"] == calls and calls <= writes <= 16 * calls and
            groups["write"]["calls"] == writes and groups["control"]["calls"] == 2 * (writes - calls),
            "sqlite", "SQL counters disagree with completed writes")
    backend.validate_transactions(groups)
    windows = {}
    end = epoch + max(r.end_ns or 0 for r in rows)
    for start, duration, begin, _ in commit["slowest"]:
        require(start + duration <= epoch or epoch <= begin <= start + duration <= end,
                "sqlite", "Out-of-range transaction")
    for key in ("commit", "checkpoint"):
        if key not in groups:
            continue
        spans = [(start - epoch, start - epoch + duration)
                 for start, duration, *_ in groups[key]["slowest"]]
        windows[key] = [backend.covered_ns((max(a, r.issue_ns), min(b, r.end_ns))
                                           for a, b in spans if a < r.end_ns and b > r.issue_ns)
                        if r.result == "ok" else None for r in rows]
    return windows


def summarize(rows, config):
    rate, clients = config["rate"], config["clients"]
    require(len(rows) == rate * config["seconds"], "schedule", "Missing arrival")
    last = 0
    occupied = [[] for _ in range(clients)]
    ids, ok = [], []
    for i, r in enumerate(rows):
        require(type(r.due_ns) is int and type(r.release_ns) is int and
                r.due_ns == i * NS // rate and r.release_ns >= max(last, r.due_ns),
                "schedule", "Changed deadline or early dispatch")
        last = r.release_ns
        if r.result == "dropped":
            require(r == Row(r.due_ns, last), "schedule", "A dropped arrival cannot have a reply")
            continue
        require(all(type(n) is int for n in (r.issue_ns, r.end_ns, r.client)) and
                last <= r.issue_ns <= r.end_ns and 0 <= r.client < clients,
                "schedule", "Invalid request timestamps or client")
        occupied[r.client].append((r.issue_ns, r.end_ns))
        if r.result == "ok":
            require(type(r.note_id) is int, "content", "Invalid ID")
            ids.append(r.note_id)
            ok.append(r)
        else:
            require(r.note_id is None, "content", "Failed request returned an ID")
    for spans in occupied:
        require(all(x[1] <= y[0] for x, y in zip(spans, spans[1:])), "schedule", "Overlapping client requests")
    counts = Counter(r.result for r in rows)
    faults = len(rows) - len(ok) - counts["dropped"]
    if not faults:
        require(sorted(ids) == list(range(clients + 1, clients + len(ids) + 1)),
                "content", "Missing or repeated acknowledgment")
    elapsed = max(config["seconds"] * NS, last, max(r.end_ns or 0 for r in rows))
    return dict(offered=len(rows), issued=len(rows) - counts["dropped"], completed=len(ok),
                counts=dict(counts), dropped=counts["dropped"], faults=faults,
                error_fraction=1 - len(ok) / len(rows), elapsed_ns=elapsed, goodput_rps=len(ok) * NS / elapsed,
                overdue=sum((r.release_ns - r.due_ns) * rate >= NS for r in rows),
                release_lag=distribution(r.release_ns - r.due_ns for r in rows),
                dispatch_lag=distribution(r.issue_ns - r.due_ns for r in rows if r.issue_ns is not None)
                if len(ok) + faults else None,
                scheduled=distribution(r.end_ns - r.due_ns for r in ok) if ok else None,
                issued_latency=distribution(r.end_ns - r.issue_ns for r in ok) if ok else None)


def timing_gate(summary, limits):
    failures = []
    if limits and (summary["dropped"] or summary["faults"]):
        failures.append(f"Incomplete load ({summary['dropped']} dropped, {summary['faults']} failed)")
    for name, limit in limits.items():
        require(name in GATES and type(limit) in (int, float) and isfinite(limit) and limit > 0,
                "settings", "Latency limits must be finite and positive")
        series, field = GATES[name]
        actual = (summary.get(series) or {}).get(field)
        if actual is None or not isfinite(actual):
            failures.append(f"Missing {series}.{field} samples")
        elif actual > limit:
            failures.append(f"{series}.{field} {actual} > {limit} ms")
    return dict(limits=limits, passed=not failures if limits else None, failures=failures)


def sources(project):
    return {f"{name}/{p.name}": p for name, folder in
            (("StoreApi", project), ("CSharpX.Routing", ROOT / "examples/CSharpX.Routing"))
            for p in sorted(folder.iterdir()) if p.suffix in (".csxx", ".csxxproj")}


def validate(config):
    rate, seconds, clients = config["rate"], config["seconds"], config["clients"]
    require(all(type(config[k]) is bool for k in ("sqlite_tail", "passive_checkpoint"))
            and all(type(config[k]) is int for k in ("clients", "rate", "slots", "workers", "seconds", "backlog"))
            and 1 <= clients <= 128 and clients <= config["slots"] <= 1024
            and 1 <= config["workers"] <= 128 and 1 <= config["backlog"] <= 65536
            and 1 <= rate <= 50000 and 1 <= seconds <= 3600 and rate * seconds <= 250000,
            "settings", "Use 1..128 clients and workers, clients..1024 slots, 1..65536 backlog, "
            "1..50000 requests/s, 1..3600 seconds and at most 250000 arrivals")


def inputs(count):
    return hashlib.sha256(b"\n".join(payload(i) for i in range(count))).hexdigest()


def dependencies():
    return {p.name: digest(p) for p in (Path(backend.__file__), Path(store_compare.__file__),
                                        ROOT / "tools/verify_store_api.py")}


def matching_drivers(report):
    expected = dependencies()
    runner = report["runner_sha256"]
    if runner in (LEGACY_RUNNER, SERIES_RUNNER):
        expected["backend_soak.py"] = LEGACY_BACKEND
    elif runner != digest(Path(__file__)):
        return False
    return report["drivers_sha256"] == expected


def verify(report, project, compiler=None, *, require_checkpoint=False, database_dir=None):
    config = report["settings"]
    validate(config)
    # Cross-host replay has no access to the original filesystem. Compare
    # the redacted placement only when a caller explicitly requests one.
    location = report.get("database_location")
    require(backend.valid_database_location(location), "replay", "Invalid database location metadata")
    if database_dir is not None:
        require(location == backend.database_location(database_dir), "replay", "Different database placement")
    require(type(report["checkpoint_required"]) is bool, "replay", "Invalid checkpoint requirement")
    require_checkpoint = require_checkpoint or report["checkpoint_required"]
    require(not require_checkpoint or (config["sqlite_tail"] and config["passive_checkpoint"]),
            "replay", "Checkpoint verification requires a traced maintenance run")
    rows = [Row(*r) for r in report["rows"]]
    require(report["schema"] == 1 and report["flags"] == FLAGS and report["columns"] == list(Row._fields)
            and matching_drivers(report) and
            report["sources_sha256"] == {k: digest(v) for k, v in sources(project).items()} and
            report["input_sha256"] == inputs(len(rows)) and
            all(re.fullmatch(r"[a-f0-9]{64}", report[k]) for k in ("compiler_sha256", "binary_sha256")) and
            (compiler is None or report["compiler_sha256"] == digest(compiler)),
            "replay", "Source, compiler or input changed")
    summary = summarize(rows, config)
    gate = report["timing_gate"]
    expected_gate = timing_gate(summary, gate["limits"])
    require(gate == expected_gate and gate["passed"] is expected_gate["passed"],
            "replay", "Incorrect timing gate result")
    writes = config["clients"] + summary["completed"]
    require(not summary["faults"] and summary == report["summary"] and
            report["complete"] is report["verified"] is (summary["dropped"] == 0) and
            report["sqlite"] == dict(integrity="ok", rows=writes) and
            report["drained_requests"] == config["clients"] + len(rows) + 1,
            "replay", "Invalid summary or incomplete verification")
    if config["sqlite_tail"]:
        expected = overlap(report["sqlite_trace"], report["seed_ns"], report["epoch_ns"], rows, writes)
        checkpoints = report["sqlite_trace"]["groups"].get("checkpoint", {}).get("calls", 0)
        require(config["passive_checkpoint"] or checkpoints == 0, "replay", "Unexpected background checkpoint")
        require(not require_checkpoint or checkpoints > 0, "sqlite", "No passive checkpoint call was recorded")
        require(report["overlap_ns"] == expected, "replay", "Invalid SQL overlap")
    else:
        require("overlap_ns" not in report and "sqlite_trace" not in report, "replay", "Unexpected trace")


def measure(args, work, report, database_root):
    exe = build_application(args, work, report)
    run_application(args, work, report, database_root, exe)


def build_application(args, work, report):
    paths = sources(args.project)
    for name, path in paths.items():
        (work / name).parent.mkdir(exist_ok=True)
        shutil.copyfile(path, work / name)
    report.update(sources_sha256={name: digest(work / name) for name in paths},
                  compiler_sha256=digest(args.compiler),
                  compiler=subprocess.check_output([args.compiler, "--version"], text=True, timeout=20).strip())
    subprocess.run([args.compiler, "build", work / "StoreApi", *FLAGS], cwd=work, check=True, timeout=120)
    exe = work / "StoreApi/bin/Release" / ("StoreApi" + backend.EXE)
    report["binary_sha256"] = digest(exe)
    return exe


def run_application(args, work, report, database_root, exe):
    config = report["settings"]
    bodies = [payload(i) for i in range(args.rate * args.seconds)]
    report.update(input_sha256=inputs(len(bodies)))
    db = database_root / "notes.db"
    trace = backend.SqliteTrace() if args.sqlite_tail else None
    budget = args.clients + len(bodies) + 1
    args.process_reuse_bytes = None
    args.deadline_seconds = 120 + 2 * args.seconds
    with backend.serve(exe, db, budget, args, "normal", report, trace=trace, service_work=work) as (_, port):
        rows, seed, epoch = traffic(port, config, bodies)
        report.update(rows=rows, seed_ns=seed, epoch_ns=epoch)
        summary = summarize(rows, config)
        report.update(summary=summary, complete=not summary["dropped"] and not summary["faults"],
                      timing_gate=timing_gate(summary, args.limits))
        require(not summary["faults"], "requests", f"Request failures {summary['counts']}")
        # Drain the exact finite request budget without retrying a dropped write.
        with closing(backend.Session(port)) as probe:
            for _ in range(summary["dropped"]):
                probe.send("GET", "/health", {200: backend.HEALTH})
            probe.send("GET", "/health", {200: backend.HEALTH}, last=True)
    report["sqlite"] = audit(db, args.clients, rows)
    if trace:
        report.update(sqlite_trace=trace.report,
                      overlap_ns=overlap(trace.report, seed, epoch, rows, report["sqlite"]["rows"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path)
    parser.add_argument("--project", type=Path, default=ROOT / "examples/StoreApi")
    parser.add_argument("--database-dir", type=Path,
                        help="Existing parent for a private, temporary database and its sidecars")
    defaults = dict(rate=400, seconds=30, clients=32, slots=64, workers=4, backlog=None)
    for name in defaults:
        parser.add_argument("--" + name, type=int)
    parser.add_argument("--sqlite-tail", action="store_true")
    parser.add_argument("--passive-checkpoint", action="store_true")
    parser.add_argument("--require-checkpoint", action="store_true",
                        help="Require a traced passive checkpoint call during the service lifetime")
    parser.add_argument("--allow-drops", action="store_true", help="Allow an explicitly incomplete overload trial")
    for name, (series, metric) in GATES.items():
        parser.add_argument("--" + name.replace("_", "-"), type=float,
                            help=f"Maximum {series}.{metric} in milliseconds")
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path)
    action.add_argument("--verify", type=Path)
    args = parser.parse_args()
    args.limits = {k: vars(args)[k] for k in GATES if vars(args)[k] is not None}
    if any(not isfinite(x) or x <= 0 for x in args.limits.values()):
        parser.error("Latency limits must be finite and positive")

    def check_gate(gate):
        if gate["passed"] is False:
            parser.error("Timing gate failed. " + ". ".join(gate["failures"]))

    if args.verify:
        report = json.loads(args.verify.read_bytes())
        verify(report, args.project, args.compiler, require_checkpoint=args.require_checkpoint,
               database_dir=args.database_dir)
        for name in defaults:
            if vars(args)[name] is not None and report["settings"][name] != vars(args)[name]:
                parser.error(f"Report has a different --{name}")
        for flag in ("sqlite_tail", "passive_checkpoint"):
            if vars(args)[flag] and not report["settings"][flag]:
                parser.error("Report did not use --" + flag.replace("_", "-"))
        check_gate(report["timing_gate"])
        check_gate(timing_gate(report["summary"], args.limits))
        if not args.allow_drops and not report["complete"]:
            parser.error("One or more scheduled arrivals were dropped")
        if report["complete"]:
            print("Verified schedule, source hashes, accounting, quantiles and optional SQLite overlap.")
        else:
            print(f"Incomplete overload trial. Replayed accounting for {report['summary']['dropped']} drops.")
        return
    if sys.platform == "win32" and sys.version_info < (3, 11):
        parser.error("Use Python 3.11+ for high-resolution sleep on Windows")
    if args.require_checkpoint and not (args.sqlite_tail and args.passive_checkpoint):
        parser.error("--require-checkpoint requires --sqlite-tail and --passive-checkpoint")
    if args.database_dir is not None and not args.database_dir.is_dir():
        parser.error("--database-dir must name an existing directory")
    for name, value in defaults.items():
        if vars(args)[name] is None:
            setattr(args, name, value)
    if args.backlog is None:
        args.backlog = 4 * args.clients
    settings = {k: vars(args)[k] for k in ("rate", "seconds", "clients", "slots", "workers", "backlog",
                                           "sqlite_tail", "passive_checkpoint")}
    validate(settings)
    args.compiler = (args.compiler or ROOT / "target/release" / ("csxx" + backend.EXE)).resolve(strict=True)
    report = dict(schema=1, settings=settings, flags=FLAGS, columns=list(Row._fields), verified=False,
                  database_location=backend.database_location(args.database_dir),
                  checkpoint_required=args.require_checkpoint,
                  runner_sha256=digest(Path(__file__)), drivers_sha256=dependencies(),
                  platform=platform.platform(), python=platform.python_version())
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with args.output.open("x", encoding="utf-8") as output:
        try:
            with TemporaryDirectory(prefix="CSharpX fixed arrivals ") as temp:
                work = Path(temp).resolve()
                with backend.database_workspace(args.database_dir, work) as storage:
                    measure(args, work, report, storage)
            report["verified"] = report["complete"]
            verify(report, args.project, args.compiler, database_dir=args.database_dir)
        except Exception as exc:
            # Filesystem exceptions may include the user's database path.
            error = str(exc) if args.database_dir is None else getattr(exc, "category", type(exc).__name__)
            report.update(verified=False, error=error)
            if args.database_dir is not None and isinstance(exc, OSError):
                raise backend.Failure("storage", f"Temporary workspace failed ({error})") from None
            raise
        finally:
            json.dump(report, output, allow_nan=False)
            output.write("\n")
    print(json.dumps(report["summary"], allow_nan=False))
    check_gate(report["timing_gate"])
    if not args.allow_drops and not report["complete"]:
        parser.error("One or more scheduled arrivals were dropped")


if __name__ == "__main__":
    main()
