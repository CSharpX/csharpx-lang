"""Deterministic tests for the paired StoreApi benchmark and artifact replay."""

from copy import deepcopy
import json
from pathlib import Path
import unittest

import store_compare as compare


def histogram(calls):
    return dict(calls=calls, cache_hits=0, total_ns=calls * 10,
                duration_ns=dict(upper_bounds=[0, 10, 2**64 - 1], counts=[0, calls, 0],
                                 max=10 if calls else 0))


def sql(records, commits):
    writes = 3 * records
    return dict(read=histogram(records), write=histogram(writes), begin=histogram(commits),
                commit=histogram(commits), control=histogram(2 * (writes - commits)), other=histogram(0))


def report():
    sources = {name: compare.digest(path) for name, path in compare.files(compare.ROOT).items()}
    variants = {}
    for index, name in enumerate(compare.VARIANTS):
        rows = [compare.sample({verb: [10, n + index] for verb in compare.VERBS}, 500, 2, 2)
                for n in [20, 30]]
        variants[name] = dict(sources_sha256=sources.copy(), binary_sha256="a" * 64,
                              samples=rows, sqlite_profiles=[sql(6, 3), sql(6, 2)])
    return dict(**compare.settings(2, 2, 4, 2, 2, 2), compiler_sha256=compare.digest(Path(__file__)),
                order=compare.alternating(2), sqlite_order=compare.alternating(2),
                database_location=compare.backend_soak.database_location(None),
                variants=variants, **compare.summarize(variants, 4, 2))


def traced_sample(ms=1_000_000):
    """One client creates two warmup records and one timed record."""
    def trace(events):
        events = sorted(events, key=lambda row: row[1], reverse=True)
        return dict(calls=len(events), first_ns=min((row[0] for row in events), default=0) * ms,
                    total_ns=sum(row[1] for row in events) * ms, over_100ms=0,
                    slowest=[[n * ms for n in row[:3]] + row[3:] for row in events])

    # All retained foreground SQL times inside DELETE round to zero.
    # Its only overlap is with a checkpoint extending beyond the timed load.
    commits = [[n, 1, n - 2, 1] for n in (4, 14, 34, 44, 54, 74)]
    commits.extend([[110, 50, 108, 1], [200, 0, 198, 1], [390, 0, 388, 1]])
    groups = dict(read=trace([[25, 1], [65, 1], [270, 1]]), other=trace([[1, 0]]),
                  begin=trace([[row[2], 0] for row in commits]), control=trace([]),
                  write=trace([[row[2] + 1, int(row[0] != 390)] for row in commits]),
                  commit=trace(commits), checkpoint=trace([[130, 50], [397, 30]]))
    raw = dict(warmup_ns=[ms, 90 * ms], start_ns=100 * ms, sql=dict(schema=1, groups=groups),
               offsets_ns=dict(POST=[0], PUT=[80 * ms], GET=[145 * ms], DELETE=[245 * ms]))
    durations = dict(POST=[80 * ms], PUT=[65 * ms], GET=[100 * ms], DELETE=[53 * ms])
    return compare.sample(durations, 298 * ms, 1, 1, raw)


class TestStoreCompare(unittest.TestCase):
    def test_write_limits_apply_to_each_candidate_round(self):
        data = report()
        compare.verify(data, compare.ROOT)
        compare.check_write_limits(data, 0.000031, 0.000031)
        for limits in [(0.000030, None), (None, 0.000030)]:
            with self.assertRaisesRegex(ValueError, "round 2 write"):
                compare.check_write_limits(data, *limits)
        for bad in (0, -1, float("nan"), float("inf")):
            with self.assertRaises(ValueError):
                compare.check_write_limits(data, bad)

    def test_write_summary_preserves_pooled_and_paired_results(self):
        data = report()
        text = compare.write_summary(data)
        for name in compare.VARIANTS:
            self.assertIn(f"| {name} | 12 |", text)
        self.assertIn("too few pairs", text)
        self.assertIn("P99.9 median paired difference", text)
        self.assertIn("lower in 0 of 2 pairs", text)
        for metric in ("paired_p99_ms", "paired_p999_ms"):
            data[metric]["writes"]["median_interval_95"] = dict(low=-2.3, high=4.5)
        self.assertIn("95% interval [-2.300, 4.500] ms", compare.write_summary(data))

    def test_nearest_rank_and_strict_budget(self):
        values = [n * 1_000_000 for n in range(1, 1001)]
        values[100] = 100_000_001
        self.assertEqual(compare.distribution(reversed(values)),
                         dict(requests=1000, p50_ms=500.5, p95_ms=950, p99_ms=990,
                              p999_ms=999, max_ms=1000, over_50ms=950, over_100ms=900))

    def test_duration_constraints(self):
        groups = {verb: [1] for verb in compare.VERBS}
        for invalid in ({}, dict(groups, GET=[]), dict(groups, PUT=[True]),
                        dict(groups, POST=[-1]), dict(groups, DELETE=[11])):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                compare.sample(invalid, 10, 1, 1)
        with self.assertRaisesRegex(ValueError, "available client time"):
            compare.sample(groups, 3, 1, 1)
        # One client's requests cannot overlap even if the other is idle.
        with self.assertRaisesRegex(ValueError, "available client time"):
            compare.sample({verb: [2, 2, 1] for verb in compare.VERBS}, 14, 2, 3)

    def test_whole_pair_interval(self):
        self.assertIsNone(compare.median_interval([0, 1]))
        self.assertEqual(compare.median_interval([2] * 6), dict(low=2, high=2, coverage=1 - 2/64))
        self.assertEqual(compare.median_interval(range(12, 0, -1)),
                         dict(low=3, high=10, coverage=1 - 158/4096))

    def test_order_and_ties(self):
        pairs = [(dict(p99_ms=10), dict(p99_ms=x)) for x in [8, 12, 8, 10]]
        result = compare.paired_change(pairs, "p99_ms")
        self.assertEqual(result["candidate_minus_baseline"], [-2, 2, -2, 0])
        self.assertEqual(result["lower_rounds"], 2)
        self.assertEqual(result["median"], -1)
        self.assertEqual(result["by_first_ms"], dict(baseline=-2, candidate=1))
        for clients, slots, records, rounds, profiles in [(2, 1, 2, 2, 0), (2, 2, 499, 2, 0),
                                                          (2, 2, 2, 3, 0), (2, 2, 2, 2, 1)]:
            with self.assertRaises(ValueError):
                compare.settings(clients, 4, slots, records, rounds, profiles)

    def test_sql_accounting(self):
        summary = compare.sqlite_summary([sql(12, 3), sql(12, 9)], 12)
        self.assertEqual(summary["writes_per_commit"], 6)
        self.assertEqual(summary["commits"], 12)
        self.assertEqual(summary["mean_commit_ms"], 0.00001)
        self.assertEqual(compare.sqlite_summary([sql(12, 2)], 12)['writes_per_commit'], 18)
        for invalid in (sql(12, 1), sql(11, 3), dict(sql(12, 3), begin=histogram(4)),
                        dict(sql(12, 3), control=histogram(67))):
            with self.assertRaisesRegex(ValueError, "statement counts"):
                compare.sqlite_summary([invalid], 12)
        invalid = sql(12, 3)
        invalid["commit"]["duration_ns"]["counts"][1] = 0
        with self.assertRaises(compare.backend_soak.Failure):
            compare.sqlite_summary([invalid], 12)

    def test_sql_correlation_and_writes(self):
        sample = traced_sample()
        self.assertEqual(sample["p999_ms"], 100)
        self.assertEqual(sample["writes"]["p999_ms"], 80)
        self.assertEqual(sample["writes"]["over_50ms"], 3)
        peak, put, delete = sample["sqlite_tail"]["peak_and_slow_writes"]
        self.assertEqual([peak["method"], put["method"], delete["method"]], ["POST", "PUT", "DELETE"])
        self.assertEqual(peak["commit_indices"], [0])
        self.assertEqual(peak["commit_overlap_ns"], 50_000_000)
        self.assertEqual(peak["checkpoint_overlap_ns"], 50_000_000)
        self.assertEqual(peak["retained_overlap_ns"], 71_000_000)
        self.assertEqual(put["other_sql_overlap_ns"], 1_000_000)
        self.assertEqual(put["commit_overlap_ns"], 0)
        self.assertEqual(delete["checkpoint_overlap_ns"], 1_000_000)
        self.assertEqual(delete["commit_overlap_ns"], 0)
        self.assertEqual(len(traced_sample(1)["sqlite_tail"]["peak_and_slow_writes"]), 1)

    def test_reject_impossible_trace(self):
        sample = traced_sample()
        raw = sample["sqlite_tail"]["raw"]

        def replay(trace):
            return compare.sample(sample["latency_ns"], sample["elapsed_ns"], 1, 1, trace)

        changed = deepcopy(raw)
        changed["sql"]["groups"].pop("checkpoint")
        self.assertEqual(replay(changed)["sqlite_tail"]["peak_and_slow_writes"][-1]["retained_overlap_ns"], 0)
        changed["sql"]["groups"]["commit"]["slowest"][0][3] = 33
        with self.assertRaisesRegex(compare.backend_soak.Failure, "writer transactions"):
            replay(changed)
        changed["sql"]["groups"]["commit"]["slowest"][0][3] = 2
        with self.assertRaisesRegex(compare.backend_soak.Failure, "number of writes"):
            replay(changed)
        with self.assertRaisesRegex(ValueError, "clocks disagree"):
            replay(dict(raw, warmup_ns=[10_000_000, 90_000_000]))
        with self.assertRaisesRegex(ValueError, "outside"):
            replay(dict(raw, start_ns=120_000_000))
        with self.assertRaisesRegex(ValueError, "Overlapping"):
            replay(dict(raw, offsets_ns=dict(raw["offsets_ns"], PUT=[79_999_999])))

    def test_replay_checks_overlap_and_checkpoint_arm(self):
        candidate = traced_sample()
        raw = deepcopy(candidate["sqlite_tail"]["raw"])
        raw["sql"]["groups"].pop("checkpoint")
        base = compare.sample(candidate["latency_ns"], candidate["elapsed_ns"], 1, 1, raw)
        variants = report()["variants"]
        for key, row in [("baseline", base), ("candidate", candidate)]:
            variants[key] = dict(sources_sha256=variants[key]["sources_sha256"], binary_sha256="a" * 64,
                                 samples=[row, row])
        data = dict(**compare.settings(1, 1, 4, 1, 2, 0, sqlite_tail=True, passive_checkpoint=True),
                    compiler_sha256="b" * 64, order=compare.alternating(2), sqlite_order=[],
                    database_location=compare.backend_soak.database_location(None),
                    variants=variants, **compare.summarize(variants, 2, 1))
        compare.verify(data, compare.ROOT)
        with self.assertRaisesRegex(ValueError, "Unexpected background"):
            compare.verify(dict(data, candidate_passive_checkpoint=False), compare.ROOT)
        candidate["sqlite_tail"]["peak_and_slow_writes"][0]["commit_overlap_ns"] += 1
        with self.assertRaisesRegex(ValueError, "Statistics"):
            compare.verify(data, compare.ROOT)

    def test_database_location_is_portable_but_checked_when_requested(self):
        data = report()
        with self.assertRaisesRegex(ValueError, "different database location"):
            compare.verify(data, compare.ROOT, database_dir=compare.ROOT)
        data["database_location"] = dict(custom=True, drive="D:")
        compare.verify(data, compare.ROOT)
        data["database_location"] = compare.backend_soak.database_location(compare.ROOT)
        compare.verify(data, compare.ROOT, database_dir=compare.ROOT)
        for bad in (None, {}, dict(custom=1, drive="D:"), dict(custom=True, drive="private/path")):
            with self.assertRaisesRegex(ValueError, "Invalid database location"):
                compare.verify(dict(data, database_location=bad), compare.ROOT)

    def test_artifact_replay(self):
        original = json.loads(json.dumps(report()))
        compare.verify(original, compare.ROOT, Path(__file__))
        self.assertEqual(original["variants"]["candidate"]["pooled"]["requests"], 16)
        self.assertEqual(original["variants"]["candidate"]["pooled"]["writes"]["requests"], 12)
        self.assertEqual(original["paired_p999_ms"]["writes"]["candidate_minus_baseline"], [0.000001] * 2)
        with self.assertRaisesRegex(ValueError, "Compiler hash"):
            compare.verify(original, compare.ROOT, Path(compare.__file__))
        for key, value in (("input_sha256", "a" * 64), ("flags", []), ("order", []),
                           ("sqlite_order", [["candidate", "baseline"]] * 2),
                           ("paired_p99_ms", {}), ("paired_p999_ms.writes", {}), ("sqlite_tail", True),
                           ("variants.candidate.pooled.writes.p999_ms", 100),
                           ("variants.baseline.sqlite_profiles", []),
                           ("variants.baseline.samples", []), ("variants.candidate.pooled.p99_ms", 10),
                           ("variants.candidate.samples.0.latency_ns.GET", [50, 50]),
                           ("variants.candidate.sources_sha256", {})):
            changed = deepcopy(original)
            target = changed
            *path, field = key.split(".")
            for part in path:
                target = target[int(part) if part.isdigit() else part]
            target[field] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                compare.verify(changed, compare.ROOT)


if __name__ == "__main__":
    unittest.main()
