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
                variants=variants, paired_p99_ms=compare.summarize(variants, 4, 2))


class TestStoreCompare(unittest.TestCase):
    def test_nearest_rank_and_strict_budget(self):
        values = [n * 1_000_000 for n in range(1, 1001)]
        values[100] = 100_000_001
        self.assertEqual(compare.distribution(reversed(values)),
                         dict(requests=1000, p50_ms=500.5, p95_ms=950, p99_ms=990,
                              p999_ms=999, max_ms=1000, over_100ms=900))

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
        result = compare.paired_p99(pairs)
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
        for invalid in (sql(12, 2), sql(11, 3), dict(sql(12, 3), begin=histogram(4)),
                        dict(sql(12, 3), control=histogram(67))):
            with self.assertRaisesRegex(ValueError, "statement counts"):
                compare.sqlite_summary([invalid], 12)
        invalid = sql(12, 3)
        invalid["commit"]["duration_ns"]["counts"][1] = 0
        with self.assertRaises(compare.backend_soak.Failure):
            compare.sqlite_summary([invalid], 12)

    def test_artifact_replay(self):
        original = json.loads(json.dumps(report()))
        compare.verify(original, compare.ROOT, Path(__file__))
        self.assertEqual(original["variants"]["candidate"]["pooled"]["requests"], 16)
        with self.assertRaisesRegex(ValueError, "Compiler hash"):
            compare.verify(original, compare.ROOT, Path(compare.__file__))
        for key, value in (("input_sha256", "a" * 64), ("flags", []), ("order", []),
                           ("sqlite_order", [["candidate", "baseline"]] * 2),
                           ("paired_p99_ms", {}), ("variants.baseline.sqlite_profiles", []),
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
