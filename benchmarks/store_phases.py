"""Slice verified StoreApi writer diagnostics by elapsed time. Exclude from rankings."""

import argparse
from bisect import bisect_left
import json
from pathlib import Path
import sys
from types import SimpleNamespace

import analyze_store_tail as tail
import store_writer_probe as writer
from store_sync import Sample
from backend_soak import Failure, digest, require


def phases(batch, following):
    """Disjoint writer intervals. Never assume a gap beyond the last sample."""
    b = batch
    if b.timer:
        yield "pre_begin", b.first_ns, b.wait_start_ns
        yield "wait", b.wait_start_ns, b.wait_end_ns
        yield "pre_begin", b.wait_end_ns, b.begin_ns
    else:
        yield "pre_begin", b.first_ns, b.begin_ns
    yield "begin", b.begin_ns, b.sql_ns
    yield "sql", b.sql_ns, b.commit_ns
    yield "commit", b.commit_ns, b.committed_ns
    yield "pre_reply", b.committed_ns, b.replies_ns
    yield "reply", b.replies_ns, b.finished_ns
    if following:
        yield "gap", b.finished_ns, following.first_ns


class WriterTimeline:
    """Use only the retained suffix of measured groups from writer.verify."""

    def __init__(self, data, clients):
        self.batches = [b for b in map(writer.Batch._make, data["batches"]) if b.first_id > clients]
        self.starts = [b.first_ns for b in self.batches]
        self.queued = [r.queued_ns for r in map(writer.Receipt._make, data["receipts"])]
        self.lost_prefix = data["overwritten"] > clients
        self.storage = data.get("storage", {}).get("samples")

    def window(self, lo, hi):
        require(0 <= lo < hi, "phases", "Invalid interval")
        elapsed = dict.fromkeys(("pre_begin", "wait", "begin", "sql", "commit", "pre_reply", "reply", "gap"), 0)
        counts = dict(batches=0, rows=0, full_batches=0, ready_gt_16=0, max_ready=None,
                      count_ge_17=0, queued_17_before_commit=0, wait_attempts=0, timer_rejections=0)
        if self.storage is not None:
            io = dict.fromkeys(Sample._fields[2:-1], 0)
            io.update(commit_ns=0, remaining_ns=0, slowest=None)
            counts["storage_by_commit_start"] = io
        # Include the preceding group. Its transaction or following gap can cross lo.
        first = max(0, bisect_left(self.starts, lo) - 1)
        for i in range(first, bisect_left(self.starts, hi)):
            b = self.batches[i]
            following = self.batches[i+1] if i+1 < len(self.batches) else None
            for key, start, end in phases(b, following):
                elapsed[key] += max(0, min(end, hi) - max(start, lo))
            # Keep whole-event counters aligned with the original probe's buckets.
            if lo <= b.commit_ns < hi:
                counts["batches"] += 1
                counts["rows"] += b.count
                counts["full_batches"] += b.count == b.capacity
                counts["ready_gt_16"] += b.ready > 16
                counts["max_ready"] = max(counts["max_ready"] or 0, b.ready)
                counts["count_ge_17"] += b.count >= 17
                counts["wait_attempts"] += bool(b.timer)
                counts["timer_rejections"] += b.timer == 2
                # IDs start at 1. queued_ns follows publication of the third channel value.
                j = b.first_id + 16 - 1
                counts["queued_17_before_commit"] += j < len(self.queued) and self.queued[j] < b.commit_ns
                if self.storage is not None:
                    # A v2 probe retains all batches, including the serial warmups.
                    # Whole-commit observations cannot be split at window boundaries.
                    sample = Sample._make(self.storage[b.batch_id - 1])
                    duration = b.committed_ns - b.commit_ns
                    for field in Sample._fields[2:-1]:
                        io[field] += getattr(sample, field)
                    io["commit_ns"] += duration
                    io["remaining_ns"] += duration - sum(sample[3:10:2])
                    if io["slowest"] is None or duration > io["slowest"]["duration_ns"]:
                        io["slowest"] = dict(batch_id=b.batch_id, start_ns=b.commit_ns,
                                             duration_ns=duration, **sample._asdict())
        covered = sum(elapsed.values())
        if self.batches:
            span = min(hi, self.batches[-1].finished_ns) - max(lo, self.starts[0])
            require(covered == max(0, span), "phases", "Writer intervals do not conserve elapsed time")
        return dict(start_ns=lo, end_ns=hi, covered_ns=covered, uncovered_ns=hi-lo-covered,
                    coverage="full" if covered == hi-lo else "partial" if covered else "none",
                    intersects_lost_prefix=self.lost_prefix and (not self.starts or lo < self.starts[0]),
                    phase_ns=elapsed if covered else None, **counts)

    def join(self, w):
        return {**self.window(w["start_ns"], w["end_ns"]),
                **{k: w[k] for k in ("released", "issued", "completed", "dropped", "completed_rps",
                                      "mean_inflight", "queue_end", "inflight_end")}}


def analyze(path, client_sidecar=None):
    sidecar = path.with_suffix(".writer.json")
    adjacent = path.with_suffix(".client.json")
    if client_sidecar is None and adjacent.exists():
        client_sidecar = adjacent
    args = SimpleNamespace(compiler=None, database_dir=None, run_id=None, client_sidecar=client_sidecar)
    report, data = writer.verify(path, sidecar, args)
    trial = tail.analyze(report)
    timeline = WriterTimeline(data, report["settings"]["clients"])
    windows = [timeline.join(w) for w in trial["windows_100ms"]]
    end = windows[-1]["end_ns"]
    finished = timeline.batches[-1].finished_ns if timeline.batches else 0
    return dict(schema="store-phases-v1", diagnostic_only=True, ranking_eligible=False,
                status=trial["status"], settings=trial["settings"], run_id=data["run_id"],
                epoch_ns=data["epoch_ns"], report_sha256=data["report_sha256"], writer_sha256=digest(sidecar),
                client_sha256=digest(client_sidecar) if client_sidecar else None,
                overwritten=data["overwritten"], retained_measured_batches=len(timeline.batches),
                queue=trial["queue"], completed=trial["completed"], dropped=trial["dropped"],
                total=timeline.window(0, end), windows_100ms=windows,
                after_http=timeline.window(end, finished) if finished > end else None,
                worst_3s=timeline.join(trial["worst_3s"]) if trial["worst_3s"] else None)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    parser.add_argument("--client-sidecar", type=Path, help="Defaults to the adjacent .client.json if present")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        result = analyze(args.input, args.client_sidecar)
        with args.output.open("x", encoding="utf-8") as out:
            json.dump(result, out, allow_nan=False, separators=(",", ":"))
            out.write("\n")
    except (OSError, Failure, KeyError, TypeError, ValueError, IndexError) as exc:
        parser.error(str(exc))
    print(json.dumps({k: result[k] for k in ("diagnostic_only", "status", "overwritten", "worst_3s")}))
    return 0 if result["status"] == "ok" else 1


if __name__ == "__main__":
    sys.exit(main())
