"""Replay a VFS writer capture against an independent same-host durable FlushProbe."""

import argparse
from bisect import bisect_right
import csv
import json
from pathlib import Path
import sys

import store_writer_probe as writer

sys.path.append(str(Path(__file__).resolve().parent / "store-arrivals"))
from FlushProbe import verify as flush

SLOW_NS = 100_000_000


def overlap(samples, epoch, elapsed, first_due, intervals):
    """Use file call envelopes, never assign a guessed start time to WAL sync."""
    if first_due > epoch or intervals[-1][1] < epoch + elapsed:
        raise ValueError("Independent file schedule must cover the complete arrival run")
    ends = [end for _, end in intervals]
    slow_flushes = {i for i, (start, end) in enumerate(intervals)
                    if epoch <= start and end <= epoch + elapsed and end - start > SLOW_NS}
    pairs = []
    covered = set()
    for batch, sample in enumerate(samples, 1):
        if sample.first_ns < 0 or sample.wal_sync_ns <= SLOW_NS:
            continue
        start, end = sample.first_ns + epoch, sample.last_ns + epoch
        # Multiple xSync calls can contribute to one commit. Subtract all
        # non-WAL time once from the intersection with the disjoint union.
        other = end - start - sample.wal_sync_ns
        intersect = 0
        matches = []
        for slot in range(bisect_right(ends, start), len(intervals)):
            a, b = intervals[slot]
            if a >= end:
                break
            duration = min(end, b) - max(start, a)
            if duration <= 0:
                continue
            intersect += duration
            lower = max(0, duration - other)
            if lower and slot in slow_flushes:
                covered.add(slot)
            matches.append(dict(slot=slot, flush_ns=b - a, minimum_overlap_ns=lower))
        pairs.append(dict(batch=batch, first_ns=sample.first_ns, wal_sync_ns=sample.wal_sync_ns,
                          calls=sample.wal_sync_calls, minimum_overlap_ns=max(0, intersect - other),
                          flushes=matches))
    return dict(slow_wal_batches=len(pairs), slow_flushes=len(slow_flushes),
                unmatched_slow_flushes=sorted(slow_flushes - covered), batches=pairs)


def replay(args):
    report, data = writer.verify(args.report, args.report.with_suffix(".writer.json"), args)
    if not report["complete"] or data["overwritten"]:
        raise ValueError("A complete arrival run and a full storage trace are required")
    summary, first_due, intervals = flush.read_trace(args.csv, mode="durable")
    stats = overlap(map(writer.storage.Sample._make, data["storage"]["samples"]),
                    report["epoch_ns"], report["summary"]["elapsed_ns"], first_due, intervals)
    return dict(schema=1, report_sha256=data["report_sha256"], flush_sha256=summary["sha256"],
                threshold_ns=SLOW_NS, **stats)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("csv", type=Path)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.set_defaults(trace_storage=True, database_dir=None, run_id=None, client_sidecar=None)
    try:
        print(json.dumps(replay(parser.parse_args()), indent=2))
    except (OSError, csv.Error, ValueError, TypeError, KeyError, writer.backend.Failure) as exc:
        parser.error(str(exc))
