"""Replay two predeclared Windows StoreApi periods against the fixed-arrival budgets."""

import argparse
from array import array
import hashlib
import json
from pathlib import Path

import analyze_store_tail as tail
import store_arrivals as fixed
from analyze_store_tail import check
from store_crud_gate import LIMIT_PERCENT, guard

SHARED = ("platform", "python", "compiler", "compiler_sha256", "database_location",
          "runner_sha256", "drivers_sha256", "flags")
RANKS = ("p99_ms", "p999_ms")


def plan(period):
    order = "ABBABAAB" if period == 1 else "BAABABBA"
    for index, arm in enumerate(order + order[:4], 1):
        rate = 1200 if index <= 8 else 400
        yield f"{index:02}-{arm}-{rate}.json", arm, rate


def check_writer_order(rows):
    # The single writer allocates IDs in order. Replies can race, but every
    # smaller ID must have been issued by the time a larger one is observed.
    latest_issue = 0
    for row in sorted((r for r in rows if r[5] == "ok"), key=lambda r: r[6]):
        check(latest_issue <= row[3], "Acknowledgment order contradicts serial note IDs")
        latest_issue = max(latest_issue, row[2])


def read_trial(path, project, compiler, database_dir, rate, candidate):
    with path.open("rb") as stream:
        raw = stream.read(64 * 1024 * 1024 + 1)
    check(len(raw) <= 64 * 1024 * 1024, f"Oversized report {path.name}")
    report = json.loads(raw, object_pairs_hook=tail.unique_fields)
    check(tail.matches(report["settings"], dict(tail.TARGET, rate=rate, backlog=rate)),
          f"Unexpected protocol for {path.name}")
    fixed.verify(report, project, compiler, database_dir=database_dir)
    check_writer_order(report["rows"])
    check(report["runner_sha256"] == fixed.digest(Path(fixed.__file__)), "Use the current arrival driver")
    location = report["database_location"]
    check(report["platform"].startswith("Windows-") and location["custom"] and location["drive"],
          "Expected a selected Windows volume")
    check("StoreApi/WriterProbe.csxx" not in report["sources_sha256"], "Writer probes are diagnostic only")
    measured = tail.analyze(report, gate=candidate and rate == 1200)
    queue = measured["queue"]
    trial = {k: measured[k] for k in ("status", "failures", "completed", "dropped", "goodput_rps")}
    trial.update(report_sha256=hashlib.sha256(raw).hexdigest(), binary_sha256=report["binary_sha256"],
                 start_ns=report["seed_ns"][0], end_ns=report["epoch_ns"] + measured["elapsed_ns"],
                 queue_peak=queue["peak"], recovery=queue["recovery"], recovery_ns=queue["recovery_ns"])
    if "latency" in measured:
        trial.update(scheduled=measured["latency"]["scheduled"],
                     dispatch_lag=measured["latency"]["dispatch_lag"])
    return report, trial


def summarize(trials, samples, rate):
    runs = [t for t in trials if t["rate"] == rate]
    # Never hide a dropped run behind its surviving requests, its partner,
    # or the other pairs at this rate. Keep all trials in the diagnostic.
    if not runs or any(t["status"] == "incomplete" for t in runs) or len(runs) % 2:
        return None
    result = dict(pairs=len(runs) // 2)
    for arm in "AB":
        subset = [t for t in runs if t["arm"] == arm]
        worst = {k: max(subset, key=lambda t: t["scheduled"][k])["name"] for k in RANKS}
        result[arm] = dict(scheduled=fixed.distribution(samples[rate, arm]), worst_trial=worst)
    if rate == 400:
        result["guard"] = {k: guard(result["A"]["scheduled"][k], result["B"]["scheduled"][k])
                           for k in RANKS}
    return result


def evaluate(periods, baseline, candidate, compiler, database_dir=None):
    check(1 <= len(periods) <= 2, "Provide the first period and optionally the second")
    check(len({p.resolve() for p in periods}) == len(periods), "Repeated period")
    samples = {(rate, arm): array("Q") for rate in (400, 1200) for arm in "AB"}
    identity, sources, seen = None, {}, set()
    trials, counts = [], []
    last_end = -1
    for period, folder in enumerate(periods, 1):
        check(period == 1 or counts == [12], "Finish the first period before starting the second")
        schedule = list(plan(period))
        names = sorted(p.name for p in folder.iterdir() if p.suffix.lower() == ".json")
        check(names and names == [name for name, _, _ in schedule[:len(names)]],
              f"Period {period} must follow the predeclared order without gaps")
        counts.append(len(names))
        for filename, arm, rate in schedule[:len(names)]:
            report, trial = read_trial(folder / filename, baseline if arm == "A" else candidate,
                                       compiler, database_dir, rate, arm == "B")
            name = f"P{period}/{filename}"
            check(last_end < trial["start_ns"], f"Repeated, reordered or overlapping trial {name}")
            last_end = trial["end_ns"]
            # Relative times survive clock shifts and client or note ID relabeling.
            # Missing issue/end times on drops use a sentinel outside the clock range.
            times = array("q", (t if t is not None else -1 for row in report["rows"] for t in row[:4]))
            events = hashlib.sha256(times).digest()
            del times
            check(events not in seen, f"Duplicate trial events in {name}")
            seen.add(events)
            meta = {k: report[k] for k in SHARED}
            if identity is None:
                identity = meta
            check(identity == meta, f"Inconsistent host, placement, compiler or driver in {name}")
            check(sources.setdefault(arm, report["sources_sha256"]) == report["sources_sha256"],
                  f"Changed source within arm {arm}")
            trial.update(name=name, arm=arm, rate=rate)
            trials.append(trial)
            if report["complete"]:
                samples[rate, arm].extend(row[3] - row[0] for row in report["rows"])
            del report
    if len(sources) == 2:
        check(sources["A"] != sources["B"], "A and B must identify distinct StoreApi sources")
    pooled = {str(rate): summarize(trials, samples, rate) for rate in (1200, 400)}
    high = [t for t in trials if t["arm"] == "B" and t["rate"] == 1200]
    failed = sum(t["status"] != "ok" for t in high)
    full = counts == [12, 12]
    passed = (full and all(t["status"] == "ok" for t in trials)
              and all(m["passed"] for m in pooled["400"]["guard"].values()))
    return dict(schema="store-paired-arrivals-v1", scope="fixed-arrivals-only",
                coverage="two-periods" if full else "partial", period_counts=counts, passed=passed,
                identity=identity, sources_sha256=sources, max_regression_percent=LIMIT_PERCENT,
                high_rate_candidate=dict(trials=len(high), failed=failed,
                                         failure_fraction=failed / len(high) if high else None),
                pooled=pooled, trials=trials)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("periods", type=Path, nargs="+")
    parser.add_argument("--baseline", type=Path, required=True, help="Original A StoreApi directory")
    parser.add_argument("--candidate", type=Path, required=True, help="Original B StoreApi directory")
    parser.add_argument("--compiler", type=Path, required=True, help="Original compiler for hash checks only")
    parser.add_argument("--database-dir", type=Path, help="Also check placement on the original host")
    parser.add_argument("--output", type=Path, help="Create a JSON verdict outside the input directories")
    args = parser.parse_args(argv)
    try:
        if args.output:
            check(not args.output.exists() and all(not args.output.resolve().is_relative_to(p.resolve())
                                                    for p in args.periods),
                  "Choose a new output outside both periods")
        result = evaluate(args.periods, args.baseline, args.candidate, args.compiler, args.database_dir)
        if args.output:
            with args.output.open("x", encoding="utf-8") as f:
                json.dump(result, f, indent=2, allow_nan=False)
                f.write("\n")
    except (OSError, ValueError, TypeError, KeyError, IndexError, AttributeError,
            ArithmeticError, fixed.backend.Failure) as exc:
        parser.error(str(exc))
    for t in result["trials"]:
        print(t["name"], t["status"], *t["failures"])
    high = result["high_rate_candidate"]
    print(f"{high['failed']} of {high['trials']} candidate trials missed the 1200/s budget")
    for rate, pool in result["pooled"].items():
        if pool:
            for arm in "AB":
                print(rate, arm, "pooled scheduled P99/P99.9 ms", *(pool[arm]["scheduled"][k] for k in RANKS),
                      "worst", *pool[arm]["worst_trial"].values())
            for k, m in pool.get("guard", {}).items():
                print(rate, k, f"{m['change_percent']:+.3f}%", "ok" if m["passed"] else "FAIL")
    print(result["coverage"], "fixed arrivals only", "pass" if result["passed"] else "not passed")
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
