"""Replay fixed-arrival queue depth around commits with slow aggregate WAL xSync."""

import argparse
from bisect import bisect_left, bisect_right
from hashlib import sha256
from heapq import merge
from itertools import groupby
import json
from pathlib import Path
import sys

from analyze_store_tail import MS, Timeline, check, validate
import store_writer_probe as writer


def snapshot(timeline, at):
    """Apply all events stamped at this instant together, including issue and end."""
    if not 0 <= at <= timeline.last:
        return None
    released = bisect_right(timeline.released, at)
    issued = bisect_right(timeline.issued, at)
    ended = bisect_right(timeline.ended, at)
    return dict(at_ns=at, pending=released - issued, in_flight=issued - ended)


def window(timeline, start, end):
    """Exact pending peak and nonempty time, including any existing backlog."""
    check(0 <= start <= end <= timeline.last, "Window outside the measured requests")
    first = snapshot(timeline, start)
    last = snapshot(timeline, end)
    releases, issues, ends = timeline.released, timeline.issued, timeline.ended
    a, b, c = (bisect_right(stream, start) for stream in (releases, issues, ends))
    x, y, z = (bisect_right(stream, end) for stream in (releases, issues, ends))
    changes = merge(((t, 1) for t in releases[a:x]), ((t, -1) for t in issues[b:y]))
    pending = first["pending"]
    peak = first
    nonempty = 0
    previous = start
    for at, events in groupby(changes, key=lambda pair: pair[0]):
        if pending:
            nonempty += at - previous
        pending += sum(change for _, change in events)
        if pending > peak["pending"]:
            peak = snapshot(timeline, at)
        previous = at
    if pending:
        nonempty += end - previous
    return dict(start=first, end=last, elapsed_ns=end - start, pending_peak=peak,
                pending_nonempty_ns=nonempty, released=x - a, issued=y - b, completed=z - c)


def single_sync_floor(timeline, batch, io, clients, floors):
    """Bound only actual releases strictly inside every possible placement of xSync."""
    start = io.last_ns - io.wal_sync_ns
    end = io.first_ns + io.wal_sync_ns
    if io.wal_sync_calls != 1 or start >= end:
        return None
    # Complete captures have one ordered release per row. Verified batches are
    # serial and a later write cannot be acknowledged until this COMMIT returns.
    first = bisect_right(timeline.released, start)
    stop = bisect_left(timeline.released, end)
    for index in range(first, stop):
        row = timeline.rows[index]
        check(row.note_id >= batch.first_id + batch.count and row.end_ns >= batch.committed_ns,
              "Release inside WAL sync conflicts with writer order or response time")
        check(floors[index] == 0, "Overlapping WAL sync evidence")
        # Exclude any delay from the original deadline to actual release.
        floors[index] = end - row.release_ns
    pending = max(0, stop - first - clients)
    before_end = snapshot(timeline, end - 1)
    check(pending <= before_end["pending"], "Pending floor exceeds observed queue")
    return dict(start_ns=start, end_ns=end, releases=stop - first,
                pending=pending, observed_before_end=before_end)


def floor_summary(stalls, floors, measured):
    """Use the complete run as the denominator, including zeros outside stalls."""
    intervals = [s["single_sync_floor"] for s in stalls if s["single_sync_floor"] is not None]
    scheduled = writer.fixed.distribution(floors)
    check(all(scheduled[key] <= measured[key] for key in ("p99_ms", "p999_ms", "max_ms")),
          "Scheduled floor exceeds observed response times")
    return dict(batches=len(intervals), releases=sum(i["releases"] for i in intervals),
                pending_peak=max((i["pending"] for i in intervals), default=0),
                scheduled=scheduled, observed_scheduled=measured)


def analyze(report, data, threshold_ns, context_ns):
    """Join validated batches and samples by ordinal before removing serial warmup."""
    check(report["complete"] and not data["overwritten"],
          "A complete arrival run and a full storage trace are required")
    timeline = Timeline(list(map(writer.fixed.Row._make, report["rows"])))
    clients = report["settings"]["clients"]
    floors = [0] * len(timeline.rows)
    stalls = []
    for raw, sample in zip(data["batches"], data["storage"]["samples"], strict=True):
        batch = writer.Batch._make(raw)
        io = writer.storage.Sample._make(sample)
        if batch.first_id <= clients or io.wal_sync_ns <= threshold_ns:
            continue
        commit = window(timeline, batch.commit_ns, batch.committed_ns)
        envelope = window(timeline, io.first_ns, io.last_ns)
        # Serial xSync calls can fall anywhere in the envelope. Bound their
        # intersection with the union of all nonempty-queue intervals.
        busy = envelope["pending_nonempty_ns"]
        minimum = max(0, busy + io.wal_sync_ns - envelope["elapsed_ns"])
        maximum = min(busy, io.wal_sync_ns)
        stalls.append(dict(batch_id=batch.batch_id, first_id=batch.first_id, writes=batch.count,
                           before=snapshot(timeline, batch.commit_ns - context_ns),
                           commit=commit, vfs=io._asdict(), vfs_window=envelope,
                           wal_pending_overlap_ns=dict(minimum=minimum, maximum=maximum),
                           single_sync_floor=single_sync_floor(timeline, batch, io, clients, floors),
                           after=snapshot(timeline, batch.committed_ns + context_ns)))
    observed = window(timeline, 0, timeline.last)
    floor = floor_summary(stalls, floors, report["summary"]["scheduled"])
    return dict(schema="store-wal-queue-v1", report_sha256=data["report_sha256"],
                run_id=data["run_id"], trial=data["trial"], threshold_ns=threshold_ns,
                context_ns=context_ns, warmup_batches=clients,
                measured_batches=len(data["batches"]) - clients,
                measured_requests=len(timeline.rows), observed_ns=timeline.last,
                pending_peak=observed["pending_peak"], pending_nonempty_ns=observed["pending_nonempty_ns"],
                single_sync_floor=floor, slow_wal_batches=len(stalls), stalls=stalls)


def replay(args):
    check(args.threshold_ms >= 0 and args.context_ms > 0,
          "Use a nonnegative threshold and a positive context in integer milliseconds")
    path = args.report.with_suffix(".writer.json")
    report_hash, writer_hash = writer.digest(args.report), writer.digest(path)
    report, data = writer.verify(args.report, path, args)
    # Original capture bytes are canonical. Reject duplicate JSON fields and
    # ensure both digests identify exactly the objects returned by replay.
    check("error" not in report and data["report_sha256"] == report_hash and
          sha256(writer.serialize(report)).hexdigest() == report_hash and
          sha256(writer.serialize(data)).hexdigest() == writer_hash,
          "Failed, changed or noncanonical writer capture")
    # A matching digest alone permits a re-encoded report with e.g. true
    # for schema 1. Recompute the same strict evidence as the latency gate.
    validate(report)
    result = analyze(report, data, args.threshold_ms * MS, args.context_ms * MS)
    result["writer_sha256"] = writer_hash
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path, help="arrival report with adjacent .writer.json")
    parser.add_argument("--compiler", type=Path, required=True, help="original binary for digest verification")
    parser.add_argument("--threshold-ms", type=int, default=50, help="select WAL xSync sums above this value")
    parser.add_argument("--context-ms", type=int, default=100, help="offset before and after COMMIT")
    parser.add_argument("--output", type=Path, help="new JSON file, defaults to stdout")
    parser.set_defaults(trace_storage=True, database_dir=None, run_id=None, client_sidecar=None)
    args = parser.parse_args(argv)
    try:
        result = replay(args)
        if args.output:
            with args.output.open("x", encoding="utf-8") as out:
                json.dump(result, out, indent=2, allow_nan=False)
                out.write("\n")
        else:
            json.dump(result, sys.stdout, indent=2, allow_nan=False)
            print()
    except (OSError, ValueError, KeyError, TypeError, IndexError, AttributeError, writer.backend.Failure) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
