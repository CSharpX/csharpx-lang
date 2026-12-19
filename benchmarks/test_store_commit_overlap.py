"""Check cohort boundaries and timing without running a live server."""

import unittest

import store_commit_overlap as overlap
import store_compare as compare


def sample(durations, commits):
    offsets = {verb: [] for verb in compare.WRITES}
    values = {verb: [] for verb in compare.WRITES}
    values["POST"] = durations
    offsets["POST"] = [200 * i for i in range(len(durations))]
    raw = dict(start_ns=1000, offsets_ns=offsets, sql=dict(groups=dict(commit=dict(slowest=commits))))
    return dict(sqlite_tail=dict(raw=raw), latency_ns=values)


class OverlapTests(unittest.TestCase):
    def test_includes_ties_clips_edges_and_ignores_warmup(self):
        row = sample([100, 99, 100, 101], [[0, 999], [1000, 90], [1380, 70], [1701, 12]])
        stats = overlap.summarize([row], 100)
        self.assertEqual(stats, dict(at_or_above=3, p999_ns=100, overlap_50=2, overlap_90=1,
                                     over_50ms=0, slow_overlap_90=0, longest_retained_measured_commit_ns=90))

    def test_get_ties_and_both_sql_groups_count_separately(self):
        row = sample([], [[980, 20], [1000, 50], [1200, 49], [1400, 100]])
        raw = row["sqlite_tail"]["raw"]
        raw["sql"]["groups"]["read"] = dict(slowest=[
            [900, 100], [1000, 26], [1026, 24], [1200, 49], [1390, 65]])
        raw["offsets_ns"]["GET"] = [0, 200, 400]
        row["latency_ns"]["GET"] = [100, 100, 99]
        stats = overlap.summarize_get([row], 100)
        self.assertEqual(stats, dict(at_or_above=2, p999_ns=100, read_overlap_50=1,
                                     commit_overlap_50=1, longest_retained_measured_read_ns=65))
        raw["sql"]["groups"]["read"]["slowest"] = []
        self.assertIsNone(overlap.summarize_get([row], 100)["longest_retained_measured_read_ns"])

    def test_slow_cohort_independent_of_tail_and_commit_retention(self):
        stats = overlap.summarize([sample([50_000_000, 50_000_001, 90_000_000], [])], 90_000_000)
        self.assertEqual((stats["at_or_above"], stats["over_50ms"], stats["overlap_90"]), (1, 2, 0))
        self.assertIsNone(stats["longest_retained_measured_commit_ns"])


if __name__ == "__main__":
    unittest.main()
