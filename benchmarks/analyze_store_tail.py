"""Reconstruct StoreApi write queues from immutable fixed-arrival reports."""

import argparse
from array import array
from bisect import bisect_left
from collections import Counter
from functools import lru_cache
import hashlib
from itertools import groupby
import json
from pathlib import Path
import re
import sys
from zipfile import ZipFile

import store_arrivals as fixed
from store_arrivals import NS, Row, backend

MS = NS // 1000
HISTORY = Path(__file__).with_name("store-arrivals") / "history-1200.json"
TARGET = dict(rate=1200, seconds=120, clients=32, slots=64, workers=4, backlog=1200,
              sqlite_tail=True, passive_checkpoint=False)
LATENCIES = dict(release_lag=(1, 0), pickup=(2, 1), dispatch_lag=(2, 0),
                 issued_latency=(3, 2), scheduled=(3, 0))
PROVENANCE = ("platform", "python", "flags", "compiler", "database_location", "checkpoint_required",
              "compiler_sha256", "binary_sha256", "input_sha256", "runner_sha256",
              "drivers_sha256", "sources_sha256")
input_digest = lru_cache(maxsize=32)(fixed.inputs)


def check(ok, message):
    if not ok:
        raise ValueError(message)


def unique_fields(pairs):
    fields = dict(pairs)
    check(len(fields) == len(pairs), "Duplicate JSON field")
    return fields


def matches(actual, expected):
    # JSON booleans must not compare equal to numeric counters or verdicts.
    return json.dumps(actual, sort_keys=True, allow_nan=False) == json.dumps(expected, sort_keys=True)


def validate(report):
    """Recheck internal evidence, allowing historical source and driver digests."""
    check(type(report["schema"]) is int and report["schema"] == 1 and "error" not in report
          and report["columns"] == list(Row._fields) and report["flags"] == fixed.FLAGS,
          "Failed run, unknown schema, columns or flags")
    config = report["settings"]
    fixed.validate(config)
    check(set(config) == set(TARGET), "Unexpected workload settings")
    check(len(report["rows"]) == config["rate"] * config["seconds"]
          and all(isinstance(row, list) and len(row) == len(Row._fields) for row in report["rows"]),
          "Missing rows or wrong row width")
    rows = [Row(*row) for row in report["rows"]]
    summary = fixed.summarize(rows, config)
    check(not summary["faults"] and matches(report["summary"], summary),
          "Request faults or inconsistent summary")
    check(summary["elapsed_ns"] <= (120 + 2 * config["seconds"]) * NS, "Past service deadline")
    writes = config["clients"] + summary["completed"]
    check(report["verified"] is report["complete"] is (summary["dropped"] == 0)
          and matches(report["sqlite"], dict(integrity="ok", rows=writes))
          and type(report["drained_requests"]) is int
          and report["drained_requests"] == config["clients"] + len(rows) + 1,
          "Unverified acknowledgments, database or service counters")
    gate = report["timing_gate"]
    check(matches(gate, fixed.timing_gate(summary, gate["limits"])), "Incorrect recorded timing gate")

    sources, drivers = report["sources_sha256"], report["drivers_sha256"]
    check(all(isinstance(report[k], str) and report[k] for k in ("compiler", "platform", "python"))
          and backend.valid_database_location(report["database_location"])
          and {"StoreApi/Notes.csxx", "StoreApi/Program.csxx", "StoreApi/StoreApi.csxxproj"} <= sources.keys()
          and {"backend_soak.py", "store_compare.py", "verify_store_api.py"} <= drivers.keys()
          and all(re.fullmatch("[a-f0-9]{64}", h) for h in (
              *sources.values(), *drivers.values(), report["compiler_sha256"],
              report["binary_sha256"], report["runner_sha256"]))
          and report["input_sha256"] == input_digest(len(rows)), "Missing or invalid provenance")
    seed, epoch = report["seed_ns"], report["epoch_ns"]
    check(len(seed) == 2 and all(type(t) is int for t in (*seed, epoch))
          and 0 <= seed[0] <= seed[1] <= epoch < 2**63 - summary["elapsed_ns"], "Invalid clock origin")
    required = report["checkpoint_required"]
    check(type(required) is bool and (not required or config["sqlite_tail"] and config["passive_checkpoint"]),
          "Invalid checkpoint requirement")
    if config["sqlite_tail"]:
        trace = report["sqlite_trace"]
        expected = fixed.overlap(trace, seed, epoch, rows, writes)
        checks = trace["groups"].get("checkpoint", {}).get("calls", 0)
        check(type(trace["schema"]) is int and (not required or checks)
              and (config["passive_checkpoint"] or not checks) and matches(report["overlap_ns"], expected),
              "SQLite trace or overlap mismatch")
        commits = trace["groups"]["commit"]["calls"] - config["clients"]
        check(commits <= summary["completed"] <= commits * 16, "Inconsistent warmup and timed commits")
    else:
        check("overlap_ns" not in report and "sqlite_trace" not in report, "Unexpected SQLite data")
    return rows, summary


def distribution(values):
    result = fixed.distribution(values)
    for ms in (100, 250, 500):
        count = sum(ns > ms * MS for ns in values)
        result[f"over_{ms}ms"] = count
        result[f"fraction_over_{ms}ms"] = count / len(values)
    return result


class Timeline:
    """Three independent event streams. Requests may finish out of arrival order."""

    def __init__(self, rows):
        self.rows = rows
        self.due = [r.due_ns for r in rows]
        self.dropped = [r.release_ns for r in rows if r.issue_ns is None]
        self.released = [r.release_ns for r in rows if r.issue_ns is not None]
        self.issued = sorted(r.issue_ns for r in rows if r.issue_ns is not None)
        self.ended = sorted(r.end_ns for r in rows if r.end_ns is not None)
        self.last = max(self.ended[-1:] + self.dropped[-1:], default=0)

    def window(self, lo, hi):
        check(0 <= lo < hi, "A window must have positive width")
        streams = self.released, self.issued, self.ended
        a, b, c = [bisect_left(s, lo) for s in streams]
        x, y, z = [bisect_left(s, hi) for s in streams]
        # Integrate intervals already open at lo, then apply each change at its actual time.
        busy = ((b - c) * (hi - lo) + sum(hi - t for t in self.issued[b:y])
                - sum(hi - t for t in self.ended[c:z]))
        cohort = self.rows[bisect_left(self.due, lo):bisect_left(self.due, hi)]
        return dict(start_ns=lo, end_ns=hi, released=x-a, issued=y-b, completed=z-c,
                    dropped=bisect_left(self.dropped, hi) - bisect_left(self.dropped, lo),
                    completed_rps=(z-c) * NS / (hi-lo), mean_inflight=busy / (hi-lo),
                    queue_end=x-y, inflight_end=y-z, due=len(cohort),
                    scheduled=fixed.distribution(r.end_ns - r.due_ns for r in cohort)
                    if cohort and not self.dropped else None)

    def windows(self, width, period):
        check(width > 0, "A window must have positive width")
        stop = max(period, self.last + 1)
        return [self.window(t, min(t + width, stop)) for t in range(0, stop, width)]

    def worst(self, period):
        # On the integer clock a half-open rolling count can decrease only
        # when the lower edge moves one nanosecond past a completion.
        span = 3 * NS
        if period < span:
            return None
        left, minimum = 0, bisect_left(self.ended, span)
        for t in self.ended:
            start = t + 1
            if start + span > period:
                break
            count = bisect_left(self.ended, start + span) - bisect_left(self.ended, start)
            if count < minimum:
                left, minimum = start, count
        return self.window(left, left + span)

    def sweep(self, clients):
        events = sorted((t, index) for index, s in enumerate((self.released, self.issued, self.ended))
                        for t in s)
        occupancy = Counter()
        counts = [0, 0, 0]
        peak = pending = busy = previous = above120 = above600 = longest = 0
        peak_at = peak_counts = first_clear = low = recovered = start = None
        for t, changes in groupby(events, key=lambda event: event[0]):
            dt = t - previous
            occupancy[busy] += dt
            if pending > 120:
                above120 += dt
            if pending > 600:
                above600 += dt
            if low is not None and recovered is None and t - low >= NS:
                recovered = low - peak_at
            for _, index in changes:
                counts[index] += 1
            pending, busy = counts[0] - counts[1], counts[1] - counts[2]
            check(pending >= 0 and 0 <= busy <= clients, "Invalid event balance")
            if pending > peak:
                peak, peak_at, peak_counts = pending, t, counts.copy()
                first_clear = low = recovered = None
            if pending and start is None:
                start = t
            if not pending and start is not None:
                longest = max(longest, t - start)
                start = None
                if first_clear is None:
                    first_clear = t - peak_at
            if pending > 12:
                low = None
            elif peak > 60 and low is None:
                low = t
            previous = t
        check(pending == busy == 0, "Unfinished work")
        state = "not_required" if peak <= 60 else "confirmed" if recovered is not None else "unconfirmed"
        queue = dict(peak=peak, peak_ns=peak_at, peak_counts=peak_counts, first_clear_ns=first_clear,
                     recovery_ns=recovered, recovery=state, above_120_ns=above120, above_600_ns=above600,
                     longest_nonempty_ns=longest)
        integral = sum(i * n for i, n in occupancy.items())
        check(integral == sum(self.ended) - sum(self.issued), "In-flight duration mismatch")
        occupancy[0] += self.last - previous
        return queue, dict(observed_ns=self.last, occupancy_ns=[occupancy[i] for i in range(clients + 1)],
                           mean=integral / self.last if self.last else None)

    def trigger(self, windows):
        streak = 0
        for w in windows:
            if w["end_ns"] - w["start_ns"] != 100 * MS:
                break
            streak = streak + 1 if w["queue_end"] > 60 else 0
            if streak == 3:
                at = w["end_ns"]
                lo, hi = max(0, at - 2 * NS), min(self.last + 1, at + 4 * NS)
                events = []
                for i, row in enumerate(self.rows):
                    kinds = Row._fields[:4] if row.issue_ns is not None else ("due_ns", "dropped_ns")
                    events.extend((t, i, kind) for kind, t in zip(kinds, row) if lo <= t < hi)
                events.sort()
                return dict(at_ns=at, start_ns=lo, end_ns=hi,
                            columns=["ns", "row_index", "event"], events=events)
        return None


def sql_summary(report, reference):
    if not report["settings"]["sqlite_tail"]:
        return None
    commit = report["sqlite_trace"]["groups"]["commit"]
    measured = commit["calls"] - report["settings"]["clients"]
    retained = commit["slowest"]
    if reference:
        hits = [r for r in retained if reference["start_ns"] <= r[0] - report["epoch_ns"] < reference["end_ns"]]
        reference.update(retained_commits=len(hits), retained_size16=sum(r[3] == 16 for r in hits),
                         retained_commit_ns=sum(r[1] for r in hits))
    return dict(measured_commits=measured, mean_batch=report["summary"]["completed"] / measured if measured else None,
                retained=len(retained), retained_size16=sum(r[3] == 16 for r in retained),
                max_commit_ns=retained[0][1])


def budget(trial):
    q, latency = trial["queue"], trial["latency"]
    failures = [f"Expected {k}={v}" for k, v in TARGET.items() if trial["settings"][k] != v]
    for ok, reason in (
        (trial["completed"] == 144000, "Expected 144000 completed writes"),
        (trial["goodput_rps"] >= 1194, "Goodput below 1194/s"),
        (latency["scheduled"]["p99_ms"] <= 100, "Scheduled P99 exceeds 100 ms"),
        (latency["scheduled"]["p999_ms"] <= 150, "Scheduled P99.9 exceeds 150 ms"),
        (latency["dispatch_lag"]["p99_ms"] <= 75, "Dispatch P99 exceeds 75 ms"),
        (q["peak"] <= 120, "Queue peak exceeds 120"),
        (q["peak"] <= 60 or q["recovery_ns"] is not None, "Sustained recovery unconfirmed"),
        (q["recovery_ns"] is None or q["recovery_ns"] <= NS, "Recovery start exceeds 1 s"),
    ):
        if not ok:
            failures.append(reason)
    return failures


def analyze(report, gate=False, pool=None):
    rows, summary = validate(report)
    cfg, period = report["settings"], report["settings"]["seconds"] * NS
    trial = {k: summary[k] for k in ("offered", "completed", "dropped", "faults", "goodput_rps", "elapsed_ns")}
    trial.update(settings=cfg, epoch_ns=report["epoch_ns"], provenance={k: report[k] for k in PROVENANCE},
                 recorded_gate=report["timing_gate"], failures=report["timing_gate"]["failures"].copy())
    timeline = Timeline(rows)
    queue, inflight = timeline.sweep(cfg["clients"])
    small = timeline.windows(100 * MS, period)
    reference = timeline.window(4500 * MS, 7500 * MS) if period >= 7500 * MS else None
    trial.update(queue=queue, inflight=inflight, worst_3s=timeline.worst(period),
                 windows_100ms=small, windows_500ms=timeline.windows(500 * MS, period),
                 trigger=timeline.trigger(small), reference_window=reference, sql=sql_summary(report, reference))
    if summary["dropped"]:
        trial.update(status="incomplete")
        trial["failures"].append(f"{summary['dropped']} dropped arrivals")
        return trial
    trial["latency"] = {}
    for key, (end, start) in LATENCIES.items():
        samples = [r[end] - r[start] for r in rows]
        trial["latency"][key] = distribution(samples)
        if pool is not None:
            pool[key].extend(samples)
    worst = max(range(len(rows)), key=lambda i: rows[i].end_ns - rows[i].due_ns)
    trial["worst_sample"] = dict(row_index=worst, **rows[worst]._asdict())
    if gate:
        if "StoreApi/WriterProbe.csxx" in report["sources_sha256"]:
            trial["failures"].append("Writer instrumentation is ineligible for performance acceptance")
        trial["failures"].extend(budget(trial))
    trial["status"] = "over_budget" if trial["failures"] else "ok"
    return trial


def pooled(trials, samples):
    def signature(t):
        # Native builds of the same sources can have distinct embedded timestamps.
        return t["settings"], {k: v for k, v in t["provenance"].items() if k != "binary_sha256"}

    check(all(t["status"] in ("ok", "over_budget") for t in trials), "Cannot pool failed or incomplete data")
    check(all(matches(signature(t), signature(trials[0])) for t in trials), "Incompatible settings or provenance")
    return dict(latency={k: distribution(v) for k, v in samples.items()},
                worst_trial={k: max(trials, key=lambda t: t["latency"]["scheduled"][k])["name"]
                             for k in ("p99_ms", "p999_ms")})


def history_values(t):
    q, lat, w = t["queue"], t["latency"], t["reference_window"]
    return dict(sha256=t["sha256"], scheduled99=lat["scheduled"]["p99_ms"],
                scheduled999=lat["scheduled"]["p999_ms"], pickup99=lat["pickup"]["p99_ms"],
                dispatch99=lat["dispatch_lag"]["p99_ms"], issued99=lat["issued_latency"]["p99_ms"],
                over100=lat["scheduled"]["over_100ms"], over500=lat["scheduled"]["over_500ms"],
                peak=q["peak"], peak_ns=q["peak_ns"], peak_counts=q["peak_counts"],
                above_120_ns=q["above_120_ns"], above_600_ns=q["above_600_ns"],
                first_clear_ns=q["first_clear_ns"], recovery_ns=q["recovery_ns"],
                reference_counts=[w[k] for k in ("released", "issued", "completed")],
                reference_inflight=w["mean_inflight"], reference_commit_ns=w["retained_commit_ns"],
                reference_size16=w["retained_size16"], timed_commits=t["sql"]["measured_commits"],
                worst_3s=t["worst_3s"]["completed"])


def check_history(trials):
    expected = json.loads(HISTORY.read_bytes())["trials"]
    check(len(expected) == 4, "Missing historical expectations")
    for name, values in expected.items():
        found = [t for t in trials if t["name"] == name and t["status"] in ("ok", "over_budget")]
        check(len(found) == 1 and matches(history_values(found[0]), values),
              f"Missing or different historical sample {name}")


def read_reports(path):
    """Yield individual results even if a sibling is malformed. Never extract a ZIP."""
    if path.is_dir():
        for item in sorted(path.glob("*.json")):
            yield item.name, item.open
    elif path.suffix.lower() == ".zip":
        with ZipFile(path) as archive:
            for item in archive.infolist():
                if not item.is_dir() and item.filename.lower().endswith(".json"):
                    yield Path(item.filename).name, lambda _, member=item: archive.open(member)
    else:
        yield path.name, path.open


def show(trial, timeline):
    print(trial["name"], trial["status"], *trial["failures"])
    if "queue" not in trial:
        return
    q = trial["queue"]
    if "latency" in trial:
        s = trial["latency"]["scheduled"]
        print(f"  P99={s['p99_ms']:.3f}ms P99.9={s['p999_ms']:.3f}ms "
              f"pickup99={trial['latency']['pickup']['p99_ms']:.3f}ms >100ms={s['over_100ms']}")
    print(f"  {trial['goodput_rps']:.2f}/s Qmax={q['peak']} Q>120={q['above_120_ns']/NS:.3f}s "
          f"first_clear_ns={q['first_clear_ns']} "
          f"recovery_ns={q['recovery_ns'] if q['recovery_ns'] is not None else q['recovery']}")
    for key in ("worst_3s", "reference_window"):
        w = trial[key]
        if w:
            print(f"  {key} [{w['start_ns']/NS:.9f},{w['end_ns']/NS:.9f}) "
                  f"{w['released']}/{w['issued']}/{w['completed']} mean_inflight={w['mean_inflight']:.3f}")
    if timeline:
        print("  seconds  released  issued  completed  queued  in_flight")
        totals = Counter()
        for w in trial["windows_500ms"]:
            totals.update({k: w[k] for k in ("released", "issued", "completed")})
            print(f"  {w['end_ns']/NS:7.3f}  {totals['released']:8}  {totals['issued']:6}  "
                  f"{totals['completed']:9}  {w['queue_end']:6}  {w['inflight_end']:9}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", nargs="+", type=Path, help="JSON, ZIP or directory of fixed-arrival JSONs")
    parser.add_argument("--output", type=Path, help="Create a new derived JSON file")
    parser.add_argument("--timeline", action="store_true", help="Print cumulative counts every 500 ms")
    parser.add_argument("--pool", action="store_true", help="Also compute quantiles across compatible trials")
    parser.add_argument("--gate-1200", action="store_true", help="Require the 120-second single-trial budgets")
    parser.add_argument("--check-history", action="store_true", help="Verify all four pinned Windows probes")
    parser.add_argument("--allow-drops", action="store_true", help="Accept incomplete overload accounting only")
    args = parser.parse_args(argv)
    result = dict(schema=1, analyzer_sha256=fixed.digest(Path(__file__)), clock_hz=NS,
                  gate_1200=args.gate_1200, check_history=args.check_history, allow_drops=args.allow_drops,
                  trials=[], pooled=None, errors=[])
    trials, errors, seen = result["trials"], result["errors"], set()
    samples = {key: array("Q") for key in LATENCIES} if args.pool else None
    for path in args.inputs:
        try:
            before = len(trials)
            for name, opener in read_reports(path):
                trial = dict(name=name, status="invalid", failures=[])
                try:
                    with opener("rb") as stream:
                        data = stream.read(64 * 1024 * 1024 + 1)
                    check(len(data) <= 64 * 1024 * 1024, "Report exceeds 64 MiB")
                    sha = hashlib.sha256(data).hexdigest()
                    trial.update(sha256=sha, run_id=sha[:16])
                    report = json.loads(data, object_pairs_hook=unique_fields)
                    # A second serialization of the same events is still one trial.
                    identity = [report[k] for k in ("seed_ns", "epoch_ns", "rows")]
                    events = hashlib.sha256(json.dumps(identity, separators=(",", ":")).encode()).digest()
                    check(events not in seen, "Duplicate input")
                    seen.add(events)
                    trial.update(analyze(report, args.gate_1200, samples))
                except Exception as exc:
                    trial["failures"].append(f"{type(exc).__name__} {exc}")
                trials.append(trial)
                show(trial, args.timeline)
            check(len(trials) > before, "No JSON inputs")
        except Exception as exc:
            errors.append(f"{path.name} {exc}")
    try:
        if args.check_history:
            check_history(trials)
        if args.pool and not errors:
            result["pooled"] = pooled(trials, samples)
            print("Pooled scheduled", json.dumps(result["pooled"]["latency"]["scheduled"]))
    except (KeyError, TypeError, ValueError) as exc:
        errors.append(str(exc))
    for error in errors:
        print(error, file=sys.stderr)
    counts = Counter(t["status"] for t in trials)
    result.update(counts=dict(counts), failure_fraction=1 - counts["ok"] / len(trials) if trials else None)
    passed = not errors and all(t["status"] == "ok" or
                                (t["status"] == "incomplete" and args.allow_drops and not args.gate_1200
                                 and t["recorded_gate"]["passed"] is None) for t in trials)
    result["passed"] = passed
    if args.output:
        try:
            with args.output.open("x", encoding="utf-8") as out:
                json.dump(result, out, allow_nan=False, separators=(",", ":"))
                out.write("\n")
        except OSError as exc:
            parser.error(str(exc))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main())
