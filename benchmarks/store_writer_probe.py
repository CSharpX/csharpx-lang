"""Record StoreApi writer decisions in an isolated native fixed-arrival diagnostic."""

import argparse
from bisect import bisect_left
from contextlib import nullcontext
import json
from pathlib import Path
import platform
import shutil
import struct
import sys
from tempfile import TemporaryDirectory
from typing import NamedTuple

import backend_soak as backend
import store_arrivals as fixed
import store_sync as storage
from backend_soak import ROOT, digest, require

HELPER = Path(__file__).with_suffix(".c")
CAPACITY = 8192
# Retain replay of ordinary v1 sidecars produced before the optional VFS probe.
LEGACY_PROBE = "6a941501839c761b125753d453fc5cf8ab931451c214043115da4e7e209dca5c"
WINDOW = 100_000_000
REASONS = ("wait", "timer_cooldown", "insufficient_slow_commits", "saturated",
           "at_capacity", "large_queue", "idle_singleton")
BUCKETS = ("1", "2-3", "4-7", "8-11", "12-15", "16")

DECLARATIONS = """using System.Runtime.InteropServices;

static class WriterProbe
{
    [DllImport("__Internal")]
    public static extern void WriterObserveBatch(long firstId, int ready, int limit, int count,
        int reason, int timer, long first, long waitStart, long waitEnd, long begin, long sql,
        long commit, long committed, long replies, long finished);
    [DllImport("__Internal")]
    public static extern void WriterObserveReceipt(long id, long entered, long permit, long acquired,
        long queued, long received);
    [DllImport("__Internal")]
    public static extern int WriterFinish(long frequency);
}
"""


def replace(source, old, new):
    require(source.count(old) == 1, "writer", f"Expected one StoreApi anchor {old[:64]!r}")
    return source.replace(old, new)


def instrument(source):
    # Preserve the early-out precedence and one Count snapshot. A skipped
    # decision also samples Count here, a cost unique to this diagnostic.
    edits = [
        ("int capacity, long now)\n    {\n        if (cooldown > 0)",
         """int capacity, long now, out int ready, out int reason)
    {
        ready = 1 + commands.Count / 3;
        reason = 1;
        if (cooldown > 0)"""),
        ("""if (samples < 16 || slow < 12 || now < saturatedUntil) return false;
        int ready = 1 + commands.Count / 3;
        return ready < capacity && ready < 12 && (ready > 1 || now < busyUntil);""",
         """if (samples < 16 || slow < 12) reason = 2;
        else if (now < saturatedUntil) reason = 3;
        else if (ready >= capacity) reason = 4;
        else if (ready >= 12) reason = 5;
        else if (ready == 1 && now >= busyUntil) reason = 6;
        else reason = 0;
        return reason == 0;"""),
        ('bool create = method == "POST";',
         'long entered = Stopwatch.GetTimestamp();\n        bool create = method == "POST";'),
        ("if (!writer.Reader.TryRead(out var permit)) permit = await writer.Reader.ReadAsync();",
         """long permitStart = Stopwatch.GetTimestamp();
        if (!writer.Reader.TryRead(out var permit)) permit = await writer.Reader.ReadAsync();
        long acquired = Stopwatch.GetTimestamp();
        long queued = 0;"""),
        ("pending = replies.ReadAsync();",
         "queued = Stopwatch.GetTimestamp();\n            pending = replies.ReadAsync();"),
        ("long result = await pending;", """long result = await pending;
        WriterProbe.WriterObserveReceipt(result, entered, permitStart, acquired, queued, Stopwatch.GetTimestamp());"""),
        ("""if (window.ShouldWait(commands, results.Length, now) &&
                    (!drainReady || (DrainGate.MayWait(inserts, now < drainUntil, commands.Count) &&
                        (!commands.TryPeek(out var nextId) || nextId == null))))
                {""",
         """long waitStart = 0;
                long waitEnd = 0;
                long begin = 0;
                long sql = 0;
                long commit = 0;
                int timer = 0;
                if (window.ShouldWait(commands, results.Length, now, out var ready, out var reason))
                {
                    waitStart = Stopwatch.GetTimestamp();"""),
        ("window.Waited(Stopwatch.GetTimestamp() - now, accepted);", """waitEnd = Stopwatch.GetTimestamp();
                    window.Waited(waitEnd - now, accepted);
                    timer = accepted ? 1 : 2;"""),
        ('db.Execute("BEGIN IMMEDIATE");', """begin = Stopwatch.GetTimestamp();
                    db.Execute("BEGIN IMMEDIATE");
                    sql = Stopwatch.GetTimestamp();"""),
        ("""long start = Stopwatch.GetTimestamp();
                        db.Execute("COMMIT");
                        committed = true;
                        window.Committed(start, Stopwatch.GetTimestamp(), count, changed);""",
         """commit = Stopwatch.GetTimestamp();
                        db.Execute("COMMIT");
                        commitEnd = Stopwatch.GetTimestamp();
                        committed = true;
                        window.Committed(commit, commitEnd, count, changed);"""),
        ("commitStart = start;", "commitStart = commit;"),
        ("for (int i = 0; i < count; i++)\n                    if (!replies.TryWrite(Receipt.Publish(committed, results[i])))",
         """long replyStart = Stopwatch.GetTimestamp();
                for (int i = 0; i < count; i++)
                    if (!replies.TryWrite(Receipt.Publish(committed, results[i])))"""),
        ("// Coalesce work after", """WriterProbe.WriterObserveBatch(Receipt.Publish(committed, results[0]), ready, results.Length, count, reason, timer,
                    now, waitStart, waitEnd, begin, sql, commit, commitEnd, replyStart, Stopwatch.GetTimestamp());
                // Coalesce work after"""),
    ]
    for old, new in edits:
        source = replace(source, old, new)
    return source


def prepare(work, trace_storage=False):
    project = work / "source"
    project.mkdir()
    for path in (ROOT / "examples/StoreApi").iterdir():
        if path.suffix not in (".csxx", ".csxxproj"):
            continue
        code = path.read_text(encoding="utf-8")
        if path.name == "Notes.csxx":
            code = instrument(code)
        elif path.name == "Program.csxx":
            # The experimental policies can retain state from before a ring
            # wrap. Reject them at startup instead of mislabeling their skips.
            code = replace(code, 'bool steadyWait = args.Length == 5 && args[4] == "--steady-wait";',
                           "bool steadyWait = false;")
            code = replace(code, 'bool burstWait = args.Length == 5 && args[4] == "--burst-wait";',
                           "bool burstWait = false;")
            code = replace(code, 'bool drainReady = args.Length == 5 && args[4] == "--drain-ready";',
                           "bool drainReady = false;")
            code = replace(code, "--passive-checkpoint|--steady-wait|--burst-wait|--drain-ready", "--passive-checkpoint")
            code = replace(code, "using System;", "using System;\nusing System.Diagnostics;")
            code = replace(code, "await processing;\n    return 0;",
                           "await processing;\n    return WriterProbe.WriterFinish(Stopwatch.Frequency);")
        elif path.name == "StoreApi.csxxproj":
            code = replace(code, "<ItemGroup>", '<ItemGroup>\n    <NativeCompile Include="writer_probe.c" />')
        (project / path.name).write_bytes(code.encode())
    (project / "WriterProbe.csxx").write_bytes(DECLARATIONS.encode())
    # fixed.build_application copies the .csxx and .csxxproj files.
    (work / "StoreApi").mkdir()
    shutil.copyfile(HELPER, work / "StoreApi/writer_probe.c")
    if trace_storage:
        storage.configure(project, work / "StoreApi/writer_probe.c", replace)
    return project


class Batch(NamedTuple):
    batch_id: int
    first_id: int
    ready: int
    capacity: int
    count: int
    reason: int
    timer: int
    first_ns: int
    wait_start_ns: int | None
    wait_end_ns: int | None
    begin_ns: int
    sql_ns: int
    commit_ns: int
    committed_ns: int
    replies_ns: int
    finished_ns: int


class Receipt(NamedTuple):
    note_id: int
    entered_ns: int
    permit_ns: int
    acquired_ns: int
    queued_ns: int
    received_ns: int


def decode(raw, epoch, trace_storage=False):
    header = struct.Struct("=6q")
    batch = struct.Struct("=16q")
    receipt = struct.Struct("=6q")
    require(len(raw) >= header.size, "writer", "Missing writer header")
    version, hz, capacity, total, overwritten, writes = header.unpack_from(raw)
    end = header.size + batch.size * min(total, capacity)
    require(version == 1 and hz == fixed.NS and capacity == (storage.CAPACITY if trace_storage else CAPACITY) and 1 <= total <= writes <= 250128
            and overwritten == max(0, total - capacity) and len(raw) == end + writes * receipt.size,
            "writer", "Invalid writer format, frequency, overwrite count or length")
    batches = []
    for values in batch.iter_unpack(raw[header.size:end]):
        times = [t - epoch for t in values[7:]]
        if values[6] == 0:
            require(values[8:10] == (0, 0), "writer", "Unexpected wait samples")
            times[1:3] = [None, None]
        batches.append(Batch(*values[:7], *times))
    receipts = sorted(Receipt(i, *(t - epoch for t in times))
                      for i, *times in receipt.iter_unpack(raw[end:]))
    return batches, receipts


def check_receipts(report, receipts):
    epoch = report["epoch_ns"]
    clients = report["settings"]["clients"]
    seed_start, seed_end = (t - epoch for t in report["seed_ns"])
    first_commit = report["sqlite_trace"]["groups"]["commit"]["first_ns"] - epoch
    require(len(receipts) == report["sqlite"]["rows"] and
            seed_start <= receipts[0].entered_ns <= receipts[0].acquired_ns <= first_commit <=
            receipts[0].received_ns <= seed_end <= 0, "writer", "Warmup clocks disagree")
    for i, r in enumerate(receipts, 1):
        require(all(type(v) is int for v in r) and i == r.note_id and
                r.entered_ns <= r.permit_ns <= r.acquired_ns <= r.queued_ns <= r.received_ns and
                (i == 1 or receipts[i - 2].queued_ns <= r.acquired_ns),
                "writer", "Invalid receipt or permit order")
        if i <= clients:
            require(r.received_ns <= 0 and (i == 1 or receipts[i - 2].received_ns <= r.entered_ns),
                    "writer", "Invalid serial warmup")
    for row in map(fixed.Row._make, report["rows"]):
        if row.result == "ok":
            r = receipts[row.note_id - 1]
            require(row.issue_ns <= r.entered_ns <= r.received_ns <= row.end_ns,
                    "writer", "Receipt outside the audited HTTP request")


def decision(b, history, cooldown, busy, saturated):
    if cooldown:
        return 1
    if len(history) < 16 or sum(history) < 12:
        return 2
    if b.first_ns < saturated:
        return 3
    if b.ready >= b.capacity:
        return 4
    if b.ready >= 12:
        return 5
    if b.ready == 1 and b.first_ns >= busy:
        return 6
    return 0


def check_batches(report, batches, receipts, samples=None):
    commit = report["sqlite_trace"]["groups"]["commit"]
    calls = commit["calls"]
    capacity = CAPACITY if samples is None else storage.CAPACITY
    overwritten = max(0, calls - capacity)
    require(len(batches) == calls - overwritten, "writer", "Ring length disagrees with SQL")
    clients = report["settings"]["clients"]
    next_id = batches[0].first_id
    require(1 + overwritten <= next_id <= 1 + min(clients, overwritten) + 16 * max(0, overwritten - clients),
            "writer", "Invalid retained prefix")
    history = []
    # CommitWindow's zero sentinel is absolute. Warmup times are negative
    # relative to the measurement epoch and can already arm the slow history.
    zero = -report["epoch_ns"]
    cooldown = 0
    busy = saturated = zero
    for i, b in enumerate(batches):
        require(all(type(v) is int for v in b[:8] + b[10:]) and b.batch_id == i + overwritten + 1
                and b.first_id == next_id and 1 <= b.count <= b.capacity == 16 and 1 <= b.ready <= clients
                and min(b.ready, b.capacity) <= b.count
                and (b.first_id > clients or b.count == b.ready == 1) and 0 <= b.reason < len(REASONS)
                and (b.timer in (1, 2) if b.reason == 0 else b.timer == 0),
                "writer", "Invalid batch identity, size, queue or timer status")
        members = receipts[next_id - 1:next_id - 1 + b.count]
        next_id += b.count
        require(len(members) == b.count and members[0].acquired_ns <= b.first_ns <= b.begin_ns <=
                b.sql_ns <= b.commit_ns <= b.committed_ns <= b.replies_ns <= b.finished_ns and
                members[-1].acquired_ns <= b.commit_ns and
                all(b.replies_ns <= r.received_ns for r in members) and
                (i == 0 or batches[i - 1].finished_ns <= b.first_ns),
                "writer", "Invalid batch timing or reply mapping")
        # After a wrap, wait until the unknown history, cooldown and 50 ms
        # saturation guard have all expired before checking exact policy.
        if not overwritten or (i >= 64 and b.first_ns - batches[0].first_ns >= 50_000_000):
            expected = decision(b, history, cooldown, busy, saturated)
            require(b.reason == expected, "writer",
                    f"Wait decision {b.reason} in batch {b.batch_id} disagrees with expected {expected}")
        cooldown = max(0, cooldown - 1)
        if b.timer:
            require(type(b.wait_start_ns) is type(b.wait_end_ns) is int and b.ready < 12 and
                    b.first_ns <= b.wait_start_ns <= b.wait_end_ns <= b.begin_ns,
                    "writer", "Invalid optional wait")
            if b.timer == 2 or b.wait_end_ns - b.first_ns >= 4_000_000:
                cooldown = 64
        else:
            require(b.wait_start_ns is b.wait_end_ns is None, "writer", "Wait recorded on a skip")
        busy = b.committed_ns + 50_000_000 if b.count > 1 else zero
        if b.count >= 12:
            saturated = busy
        history = history[-15:] + [b.committed_ns - b.commit_ns >= 3_000_000]
    require(next_id == len(receipts) + 1, "writer", "Missing final batch")
    # These are nested SQL timings, not interchangeable with writer timings.
    for start, duration, begin, writes in commit["slowest"]:
        start -= report["epoch_ns"]
        begin -= report["epoch_ns"]
        if overwritten and start < batches[0].first_ns:
            continue
        i = bisect_left(batches, start + duration, key=lambda b: b.committed_ns)
        while i < len(batches) and batches[i].commit_ns <= start:
            b = batches[i]
            if b.begin_ns <= begin <= b.sql_ns and b.count == writes:
                if samples is not None:
                    s = samples[i]
                    require(start <= s.first_ns <= s.last_ns <= start + duration,
                            "writer", "Storage calls outside native SQL interval")
                break
            i += 1
        else:
            raise backend.Failure("writer", "Native SQL interval disagrees with writer timing")
    return overwritten


def windows(report, batches, receipts, overwritten):
    clients = report["settings"]["clients"]
    measured = [b for b in batches if b.first_id > clients]
    # Even the first retained interval may be partial. Never impute zero
    # activity for an overwritten prefix.
    partial_until = measured[0].commit_ns if overwritten > clients else -1
    horizon = max(report["summary"]["elapsed_ns"], measured[-1].commit_ns + 1 if measured else 0)
    bins = [dict(start_ns=t, coverage_complete=t > partial_until, batches=0, committed_rows=0,
                 wait_attempts=0, timer_rejections=0, actual_wait_ns=0, full_batches=0,
                 batch_histogram=dict.fromkeys(BUCKETS, 0), reasons=dict.fromkeys(REASONS, 0),
                 max_ready=0, begin_ns=0, sql_ns=0, commit_ns=0, max_commit_ns=0, reply_span_ns=0,
                 oldest_command_age_ns=None, next_batch_gap_ns=None, gap_samples=0)
            for t in range(0, horizon, WINDOW)]
    for i, b in enumerate(measured):
        w = bins[b.commit_ns // WINDOW]
        w["batches"] += 1
        w["committed_rows"] += b.count
        w["full_batches"] += int(b.count == b.capacity)
        bucket = sum(b.count >= edge for edge in (2, 4, 8, 12, 16))
        w["batch_histogram"][BUCKETS[bucket]] += 1
        w["reasons"][REASONS[b.reason]] += 1
        if b.timer:
            w["wait_attempts"] += 1
            w["timer_rejections"] += int(b.timer == 2)
            w["actual_wait_ns"] += b.wait_end_ns - b.wait_start_ns
        w["max_ready"] = max(w["max_ready"], b.ready)
        w["begin_ns"] += b.sql_ns - b.begin_ns
        w["sql_ns"] += b.commit_ns - b.sql_ns
        elapsed = b.committed_ns - b.commit_ns
        w["commit_ns"] += elapsed
        w["max_commit_ns"] = max(w["max_commit_ns"], elapsed)
        w["reply_span_ns"] += b.finished_ns - b.replies_ns
        # The producer can be descheduled between publishing and sampling.
        age = max(0, b.first_ns - receipts[b.first_id - 1].queued_ns)
        w["oldest_command_age_ns"] = max(w["oldest_command_age_ns"] or 0, age)
        if i + 1 < len(measured):
            w["gap_samples"] += 1
            w["next_batch_gap_ns"] = (w["next_batch_gap_ns"] or 0) + measured[i + 1].first_ns - b.finished_ns
    return bins


def sidecar(report, report_sha256, trial, batches, receipts, samples=None):
    require(report["settings"]["sqlite_tail"] and not report["settings"]["passive_checkpoint"] and
            (trial is None or type(trial) is str), "writer", "Invalid probe configuration")
    check_receipts(report, receipts)
    capacity = CAPACITY if samples is None else storage.CAPACITY
    trace = storage.validate(batches, samples) if samples is not None else None
    overwritten = check_batches(report, batches, receipts, samples)
    bins = windows(report, batches, receipts, overwritten)
    data = dict(schema="store-writer-probe-v1", run_id=report_sha256[:16], trial=trial,
                report_sha256=report_sha256, helper_sha256=digest(HELPER), probe_sha256=digest(Path(__file__)),
                clock="Stopwatch.GetTimestamp", epoch_ns=report["epoch_ns"],
                seed_ns=report["seed_ns"], frequency_hz=fixed.NS,
                complete=report["complete"], capacity=capacity, overwritten=overwritten,
                total_batches=overwritten + len(batches), reasons=list(REASONS), window_ns=WINDOW,
                batch_columns=list(Batch._fields), batches=batches,
                receipt_columns=list(Receipt._fields), receipts=receipts, windows=bins)
    if trace is not None:
        data.update(schema="store-writer-probe-v2", storage=trace)
    return data


def serialize(data):
    return (json.dumps(data, separators=(",", ":"), allow_nan=False, sort_keys=True) + "\n").encode()


def verify(path, writer_path, args):
    report = json.loads(path.read_bytes())
    data = json.loads(writer_path.read_bytes())
    traced = data["schema"] == "store-writer-probe-v2"
    require(traced or not getattr(args, "trace_storage", False), "writer", "Missing storage trace")
    with TemporaryDirectory(prefix="CSharpX writer replay ") as tmp:
        fixed.verify(report, prepare(Path(tmp), traced), args.compiler, database_dir=args.database_dir)
    batches = list(map(Batch._make, data["batches"]))
    receipts = list(map(Receipt._make, data["receipts"]))
    samples = list(map(storage.Sample._make, data["storage"]["samples"])) if traced else None
    expected = sidecar(report, digest(path), args.run_id or data["trial"], batches, receipts, samples)
    if not traced and data["probe_sha256"] == LEGACY_PROBE:
        expected["probe_sha256"] = LEGACY_PROBE
    require(serialize(data) == serialize(expected), "writer", "Incorrect source, report, clock or summary")
    if args.client_sidecar:
        import store_client_probe as client
        client.verify(path, args.client_sidecar)
    return report, data


def run(args, writer_path):
    config = {k: vars(args)[k] for k in ("rate", "seconds", "clients", "slots", "workers", "backlog")}
    config.update(sqlite_tail=True, passive_checkpoint=False)
    fixed.validate(config)
    args.compiler = (args.compiler or ROOT / "target/release" / ("csxx" + backend.EXE)).resolve(strict=True)
    args.passive_checkpoint = False
    args.limits = {}
    report = dict(schema=1, settings=config, flags=fixed.FLAGS, columns=list(fixed.Row._fields),
                  verified=False, database_location=backend.database_location(args.database_dir),
                  checkpoint_required=False, runner_sha256=digest(Path(fixed.__file__)),
                  drivers_sha256=fixed.dependencies(), platform=platform.platform(), python=platform.python_version())
    if args.client_sidecar:
        import store_client_probe as client
    with TemporaryDirectory(prefix="CSharpX writer ") as tmp:
        work = Path(tmp).resolve()
        args.project = prepare(work, args.trace_storage)
        with backend.database_workspace(args.database_dir, work) as database:
            with client.capture() if args.client_sidecar else nullcontext() as recording:
                fixed.measure(args, work, report, database)
        report["verified"] = report["complete"]
        fixed.verify(report, args.project, args.compiler, database_dir=args.database_dir)
        with args.output.open("xb") as output:
            output.write(serialize(report))
        batches, receipts = decode((work / "writer-probe.bin").read_bytes(), report["epoch_ns"], args.trace_storage)
        samples = (storage.decode((work / "storage-probe.bin").read_bytes(), report["epoch_ns"])
                   if args.trace_storage else None)
    try:
        data = sidecar(report, digest(args.output), args.run_id, batches, receipts, samples)
    except backend.Failure:
        # Keep the diagnostic integers even on a failed consistency check.
        # This file is deliberately ineligible for success replay.
        with writer_path.open("xb") as output:
            output.write(serialize(dict(schema="store-writer-rejected-v1", verified=False,
                                        report_sha256=digest(args.output), batches=batches, receipts=receipts, samples=samples)))
        raise
    with writer_path.open("xb") as output:
        output.write(serialize(data))
    if args.client_sidecar:
        client.save(recording, args.output, args.client_sidecar)
    return verify(args.output, writer_path, args)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path)
    action.add_argument("--verify", type=Path)
    parser.add_argument("--compiler", type=Path)
    parser.add_argument("--database-dir", type=Path)
    parser.add_argument("--run-id", help="Optional trial label, in addition to the report-derived ID")
    parser.add_argument("--allow-drops", action="store_true", help="Accept an explicitly incomplete trial")
    parser.add_argument("--sqlite-tail", action="store_true", default=True,
                        help="Required for clock and count checks. Always enabled.")
    parser.add_argument("--trace-storage", action="store_true",
                        help="Retain every commit and time native SQLite xSync and xWrite calls")
    parser.add_argument("--client-sidecar", type=Path, help="Also capture or verify the optional client probe")
    defaults = dict(rate=1200, seconds=15, clients=32, slots=64, workers=4, backlog=1200)
    for name in defaults:
        parser.add_argument("--" + name, type=int)
    args = parser.parse_args()
    path = args.output or args.verify
    writer_path = path.with_suffix(".writer.json")
    if args.verify:
        report, data = verify(path, writer_path, args)
        for k in defaults:
            if vars(args)[k] is not None and vars(args)[k] != report["settings"][k]:
                parser.error("Different --" + k)
    else:
        if sys.platform == "win32" and sys.version_info < (3, 11):
            parser.error("Use Python 3.11+ on Windows")
        if args.database_dir is not None and not args.database_dir.is_dir():
            parser.error("--database-dir must name an existing directory")
        for name, value in defaults.items():
            if vars(args)[name] is None:
                setattr(args, name, value)
        paths = [p.resolve() for p in (path, writer_path, args.client_sidecar) if p is not None]
        if len(set(paths)) != len(paths) or any(p.exists() for p in paths):
            parser.error("Use separate, new report and sidecar paths")
        path.parent.mkdir(parents=True, exist_ok=True)
        report, data = run(args, writer_path)
    print(json.dumps(dict(run_id=data["run_id"], complete=report["complete"],
                          dropped=report["summary"]["dropped"], total_batches=data["total_batches"],
                          overwritten=data["overwritten"], receipts=len(data["receipts"]),
                          wait_attempts=sum(w["wait_attempts"] for w in data["windows"]))))
    if not args.allow_drops and not report["complete"]:
        parser.error("One or more scheduled arrivals were dropped")


if __name__ == "__main__":
    main()
