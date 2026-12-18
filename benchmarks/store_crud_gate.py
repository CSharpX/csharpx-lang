"""Replay the 8- and 32-client StoreApi comparisons and guard pooled read and write tails.

Use one trusted job's two store_compare.py reports, with the same source trees
used at collection. Schema 3 records redacted placement and clock intervals.
It cannot authenticate a host, storage device or job ID.
"""

import argparse
import hashlib
import json
from math import isfinite
from pathlib import Path

import store_compare as compare
from analyze_store_tail import check, matches, unique_fields

PLAN = {8: (32, 1024), 32: (64, 3072)}  # clients -> (slots, records)
SHARED = ("compiler", "compiler_sha256", "platform", "python", "database_location")
LIMIT_PERCENT = 10


def verify(report, clients, baseline, compiler, database_dir, *, windows_volume=False):
    slots, records = PLAN[clients]
    expected = compare.settings(clients, 4, slots, records, 12, 2, sqlite_tail=True)
    fields = {"variants", "order", "sqlite_order", "paired_p99_ms", "paired_p999_ms"}
    check(set(report) == set(expected).union(SHARED, fields) and
          matches({key: report[key] for key in expected}, expected),
          f"Expected the complete {clients}-client CRUD protocol")
    check(all(isinstance(report[key], str) and report[key].strip()
              for key in ("compiler", "platform", "python")), "Missing run identity")
    compare.verify(report, baseline, compiler, database_dir=database_dir)
    if windows_volume:
        location = report["database_location"]
        check(report["platform"].startswith("Windows-") and location["custom"] and location["drive"],
              "Expected a selected Windows volume")
        a, b = (report["variants"][name]["sources_sha256"] for name in compare.VARIANTS)
        check(a != b, "A and B must identify distinct StoreApi sources")
        check("StoreApi/WriterProbe.csxx" not in a and "StoreApi/WriterProbe.csxx" not in b,
              "Writer probes are diagnostic only")

    # Schema 3 stores the samples by variant. Cross-check the alternating
    # order against the actual trace timestamps, including each warmup.
    start = None
    end = 0
    for i, order in enumerate(report["order"]):
        for name in order:
            sample = report["variants"][name]["samples"][i]
            trace = sample["sqlite_tail"]["raw"]
            check(type(trace["sql"]["schema"]) is int, "Expected an integer SQLite trace schema")
            lo, hi = trace["warmup_ns"]
            check(end < lo < hi <= trace["start_ns"], "Repeated, overlapping or out-of-order CRUD trial")
            if start is None:
                start = lo
            end = trace["start_ns"] + sample["elapsed_ns"]
    return start, end


def guard(baseline_ms, candidate_ms):
    # The driver returns nearest ranks from individual integer nanoseconds.
    # Recover those ranks before applying the inclusive percentage boundary.
    times = []
    for ms in (baseline_ms, candidate_ms):
        check(type(ms) is float and isfinite(ms) and ms > 0, "Invalid pooled tail")
        ns = round(ms * 1_000_000)
        check(ns / 1_000_000 == ms, "Expected a whole nanosecond tail")
        times.append(ns)
    before, after = times
    return dict(baseline_ms=baseline_ms, candidate_ms=candidate_ms,
                change_percent=(after - before) * 100 / before,
                passed=(after - before) * 100 <= before * LIMIT_PERCENT)


def metrics(report):
    baseline, candidate = (report["variants"][name]["pooled"] for name in compare.VARIANTS)
    rows = []
    for group, old, new in (("GET", baseline["methods"]["GET"], candidate["methods"]["GET"]),
                            ("writes", baseline["writes"], candidate["writes"])):
        for key in ("p99_ms", "p999_ms"):
            rows.append(dict(group=group, metric=key, requests_per_arm=old["requests"],
                             **guard(old[key], new[key])))
    return rows


def evaluate(paths, baseline, compiler=None, database_dir=None, *, windows_volume=False):
    runs = []
    identity = None
    for clients, path in zip(PLAN, paths, strict=True):
        data = path.read_bytes()
        report = json.loads(data, object_pairs_hook=unique_fields)
        start, end = verify(report, clients, baseline, compiler, database_dir, windows_volume=windows_volume)
        variants = report["variants"]
        meta = {key: report[key] for key in SHARED}
        meta["sources_sha256"] = {name: v["sources_sha256"] for name, v in variants.items()}
        if identity is None:
            identity = meta
        check(identity == meta, "Inconsistent compiler, host metadata, placement or sources")
        check(all(end < r["start_ns"] or start > r["end_ns"] for r in runs),
              "Overlapping client-count runs")
        # Each invocation builds fresh binaries. Their digests can differ
        # between client counts even when the compiler and sources match.
        runs.append(dict(clients=clients, start_ns=start, end_ns=end,
                         report_sha256=hashlib.sha256(data).hexdigest(),
                         binary_sha256={name: v["binary_sha256"] for name, v in variants.items()},
                         metrics=metrics(report)))
    return dict(schema="store-crud-gate-v1", max_regression_percent=LIMIT_PERCENT,
                windows_volume_required=windows_volume,
                passed=all(m["passed"] for r in runs for m in r["metrics"]),
                identity=identity, reports=runs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path, help="Original baseline source root")
    parser.add_argument("--compiler", type=Path, help="Also check the compiler file against both reports")
    parser.add_argument("--database-dir", type=Path, help="Also check recorded placement on the source host")
    parser.add_argument("--windows-volume", action="store_true",
                        help="Require a selected Windows drive and distinct uninstrumented StoreApi sources")
    parser.add_argument("--verdict", type=Path, help="New JSON file, also written for a measured regression")
    parser.add_argument("paired_8", type=Path)
    parser.add_argument("paired_32", type=Path)
    args = parser.parse_args()
    try:
        result = evaluate([args.paired_8, args.paired_32], args.baseline, args.compiler, args.database_dir,
                          windows_volume=args.windows_volume)
        if args.verdict:
            with args.verdict.open("x", encoding="utf-8") as f:
                json.dump(result, f, allow_nan=False, indent=2)
                f.write("\n")
    except (OSError, ValueError, TypeError, KeyError, IndexError, AttributeError,
            ArithmeticError, compare.backend_soak.Failure) as exc:
        parser.error(str(exc))
    for run in result["reports"]:
        for m in run["metrics"]:
            print(f"{run['clients']} clients {m['group']} {m['metric']} "
                  f"{m['baseline_ms']:.6f} -> {m['candidate_ms']:.6f} "
                  f"({m['change_percent']:+.6f}%) {'pass' if m['passed'] else 'FAIL'}")
    if not result["passed"]:
        parser.exit(1, f"Pooled CRUD latency regression exceeds {LIMIT_PERCENT}%.\n")


if __name__ == "__main__":
    main()
