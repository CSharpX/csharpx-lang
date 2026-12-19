"""Replay pooled write and GET P99.9 against retained SQLite intervals.

The retained intervals give a lower bound on clock overlap. They do not
identify a request's transaction or measure the time spent in device I/O.
"""

import argparse
import hashlib
import json
from pathlib import Path

from analyze_store_tail import check, unique_fields
from backend_soak import covered_ns
import store_compare as compare
import store_crud_gate as gate


def summarize(samples, threshold_ns):
    tail = majority = near_full = slow = slow_near_full = 0
    longest = 0
    for sample in samples:
        raw = sample["sqlite_tail"]["raw"]
        start = raw["start_ns"]
        commits = [(t, t + d) for t, d, *_ in raw["sql"]["groups"]["commit"]["slowest"] if t >= start]
        longest = max([longest] + [b - a for a, b in commits])
        for method in compare.WRITES:
            for offset, ns in zip(raw["offsets_ns"][method], sample["latency_ns"][method], strict=True):
                if ns < threshold_ns and ns <= 50_000_000:
                    continue
                begin = start + offset
                end = begin + ns
                overlap = covered_ns((max(begin, a), min(end, b))
                                     for a, b in commits if a < end and b > begin)
                if ns >= threshold_ns:
                    tail += 1
                    majority += 2 * overlap >= ns
                    near_full += 10 * overlap >= 9 * ns
                if ns > 50_000_000:
                    slow += 1
                    slow_near_full += 10 * overlap >= 9 * ns
    return dict(p999_ns=threshold_ns, at_or_above=tail, overlap_50=majority,
                overlap_90=near_full, over_50ms=slow, slow_overlap_90=slow_near_full,
                longest_retained_measured_commit_ns=longest or None)


def summarize_get(samples, threshold_ns):
    """Bound overlap with retained SQL independently for each GET in the tail.

    The reader and writer can run concurrently. Do not sum their overlap
    percentages or assign a SELECT to a request based on timing alone.
    """
    tail = read_majority = commit_majority = longest = 0
    for sample in samples:
        raw = sample["sqlite_tail"]["raw"]
        start = raw["start_ns"]
        calls = {kind: [(t, t + d) for t, d, *_ in raw["sql"]["groups"][kind]["slowest"]
                        if t >= start] for kind in ("read", "commit")}
        longest = max([longest] + [b - a for a, b in calls["read"]])
        for offset, ns in zip(raw["offsets_ns"]["GET"], sample["latency_ns"]["GET"], strict=True):
            if ns < threshold_ns:
                continue
            tail += 1
            begin = start + offset
            end = begin + ns
            for kind, intervals in calls.items():
                overlap = covered_ns((max(begin, a), min(end, b))
                                     for a, b in intervals if a < end and b > begin)
                if kind == "read":
                    read_majority += 2 * overlap >= ns
                else:
                    commit_majority += 2 * overlap >= ns
    return dict(p999_ns=threshold_ns, at_or_above=tail, read_overlap_50=read_majority,
                commit_overlap_50=commit_majority, longest_retained_measured_read_ns=longest or None)


def evaluate(paths, baseline, compiler):
    verdict = gate.evaluate(paths, baseline, compiler)
    results = []
    get_results = []
    for path, run in zip(paths, verdict["reports"], strict=True):
        data = path.read_bytes()
        check(hashlib.sha256(data).hexdigest() == run["report_sha256"], "Report changed during replay")
        report = json.loads(data, object_pairs_hook=unique_fields)
        for arm in compare.VARIANTS:
            variant = report["variants"][arm]
            pooled = variant["pooled"]["writes"]
            stats = summarize(variant["samples"], round(pooled["p999_ms"] * 1_000_000))
            check(stats["over_50ms"] == pooled["over_50ms"], "Inconsistent slow-write total")
            results.append(dict(clients=run["clients"], arm=arm, report_sha256=run["report_sha256"], **stats))
            get = variant["pooled"]["methods"]["GET"]
            reads = summarize_get(variant["samples"], round(get["p999_ms"] * 1_000_000))
            get_results.append(dict(clients=run["clients"], arm=arm, report_sha256=run["report_sha256"], **reads))
    return dict(schema="store-commit-overlap-v1", crud_budget_passed=verdict["passed"],
                results=results, get_results=get_results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--compiler", type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("reports", nargs=2, type=Path, metavar="REPORT")
    args = parser.parse_args()
    result = evaluate(args.reports, args.baseline, args.compiler)
    args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print("Write requests with >=90% retained COMMIT overlap (lower bound, not attribution)")
    for row in result["results"]:
        print(f'{row["clients"]:2} clients {row["arm"]:9} at/above pooled P99.9 '
              f'{row["overlap_90"]}/{row["at_or_above"]}, over 50 ms '
              f'{row["slow_overlap_90"]}/{row["over_50ms"]}')

    print("GET at/above pooled P99.9 with >=50% retained SQL overlap (lower bounds)")
    for row in result["get_results"]:
        print(f'{row["clients"]:2} clients {row["arm"]:9} P99.9 {row["p999_ns"]/1e6:.3f} ms '
              f'SELECT {row["read_overlap_50"]}/{row["at_or_above"]}, '
              f'COMMIT {row["commit_overlap_50"]}/{row["at_or_above"]}')
