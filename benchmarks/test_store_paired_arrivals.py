"""Offline regression tests for the fixed-rate paired verdict."""

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import store_paired_arrivals as paired
from store_paired_arrivals import fixed, tail
from test_store_arrivals import sample


class Protocol(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.periods = [self.root / "one", self.root / "two"]
        self.output = self.root / "report.json"
        self.compiler = Path(__file__)

    def test_order(self):
        for n, arms in [(1, "ABBABAABABBA"), (2, "BAABABBABAAB")]:
            expected = [(f"{i:02}-{arm}-{rate}.json", arm, rate)
                        for i, (arm, rate) in enumerate(zip(arms, [1200] * 8 + [400] * 4), 1)]
            self.assertEqual(list(paired.plan(n)), expected)

    def test_verify_sources_compiler_accounting_and_high_rate_gate(self):
        report, project = sample()
        cfg = dict(tail.TARGET, seconds=1, sqlite_tail=False)
        rows = [fixed.Row(t, t, t, t+1000, 0, "ok", 33+i)
                for i, t in enumerate(i * fixed.NS // 1200 for i in range(1200))]
        report.update(settings=cfg, rows=rows, compiler_sha256=fixed.digest(self.compiler),
                      compiler="test", python="3.12", platform="Windows-test",
                      database_location=dict(drive="D:", custom=True), summary=fixed.summarize(rows, cfg),
                      input_sha256=fixed.inputs(1200), sqlite=dict(integrity="ok", rows=1232),
                      drained_requests=1233, seed_ns=[10, 20], epoch_ns=100)
        path = self.root / "trial.json"

        def read(candidate=True, **changes):
            path.write_text(json.dumps(dict(report, **changes)), encoding="utf-8")
            return paired.read_trial(path, project, self.compiler, None, 1200, candidate)[1]

        with self.assertRaisesRegex(ValueError, "protocol"):
            read()
        # Scale down duration and omit SQL traces for a fast real verifier test.
        # The unmodified candidate budget must still require 144,000 writes.
        with patch.object(tail, "TARGET", cfg):
            self.assertEqual(read(False)["status"], "ok")
            self.assertIn("Expected 144000 completed writes", read()["failures"])
            reversed_ids = [rows[0]._replace(note_id=34), rows[1]._replace(note_id=33), *rows[2:]]
            with self.assertRaisesRegex(ValueError, "serial note IDs"):
                read(rows=reversed_ids)
            for changes in (dict(compiler_sha256="c"*64), dict(sources_sha256={}),
                            dict(drained_requests=1234), dict(sqlite=dict(integrity="ok", rows=1231)),
                            dict(settings=dict(cfg, backlog=1201)), dict(platform="Linux"),
                            dict(database_location=dict(custom=False, drive="D:"))):
                with self.subTest(changes=changes), self.assertRaises((ValueError, fixed.backend.Failure)):
                    read(**changes)

    def test_writer_order_allows_concurrent_reordering_but_checks_all_earlier_ids(self):
        rows = [fixed.Row(0, 0, 1, 4, 0, "ok", 6), fixed.Row(1, 1),
                fixed.Row(2, 2, 2, 8, 1, "ok", 5), fixed.Row(3, 3, 4, 9, 2, "ok", 4)]
        paired.check_writer_order(rows)  # Tied timestamps cannot prove a contradiction.
        rows[-1] = rows[-1]._replace(issue_ns=5)
        with self.assertRaisesRegex(ValueError, "serial note IDs"):
            paired.check_writer_order(rows)

    def series(self, counts=(12, 12)):
        # Cross-trial tests only. Individual files are replayed in the test above.
        self.reports = {}
        for n, (folder, count) in enumerate(zip(self.periods, counts), 1):
            folder.mkdir()
            for i, (name, arm, rate) in enumerate(list(paired.plan(n))[:count]):
                path = folder / name
                path.touch()
                self.reports[path] = dict(index=n*100+i, arm=arm, rate=rate)
        reader = patch.object(paired, "read_trial", side_effect=self.trial)
        self.addCleanup(reader.stop)
        reader.start()

    def trial(self, path, project, compiler, database_dir, rate, candidate):
        data = self.reports[path]
        arm, index = data["arm"], data["index"]
        self.assertEqual((project, candidate, rate), (Path(arm), arm == "B", data["rate"]))
        self.assertEqual(compiler, self.compiler)
        t = data.get("origin", index) * 3
        times = [1_000_000] * 100
        times[-1] = data.get("slow_ns", times[-1])
        rows = [[0, index, index, ns, data.get("client", 0), "ok", i + 33] for i, ns in enumerate(times)]
        report = dict.fromkeys(paired.SHARED, "fixed")
        status = data.get("status", "ok")
        report.update(complete=status != "incomplete", rows=rows,
                      sources_sha256=data.get("source", arm), **data.get("change", {}))
        return report, dict(start_ns=t, end_ns=t+1, status=status, failures=[],
                            binary_sha256=f"{index:064x}", scheduled=fixed.distribution(times))

    def invoke(self, *folders):
        with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
            return paired.main([*map(str, folders or self.periods), "--baseline", "A", "--candidate", "B",
                                "--compiler", str(self.compiler), "--output", str(self.output)])

    def test_full_series_preserves_binary_digests_and_inclusive_limit(self):
        self.series()
        self.reports[self.periods[1]/"09-B-400.json"]["slow_ns"] = 1_100_000
        self.assertEqual(self.invoke(), 0)
        data = json.loads(self.output.read_bytes())
        self.assertTrue(data["passed"])
        self.assertEqual(len({r["binary_sha256"] for r in data["trials"]}), 24)
        self.assertEqual(data["pooled"]["400"]["guard"]["p999_ms"]["change_percent"], 10)
        with self.assertRaises(SystemExit) as failure:
            self.invoke()
        self.assertEqual(failure.exception.code, 2)

    def test_low_rate_uses_pooled_raw_samples_with_worst_round(self):
        self.series()
        self.reports[self.periods[0]/"11-B-400.json"]["slow_ns"] = 1_100_001
        self.assertEqual(self.invoke(), 1)
        low = json.loads(self.output.read_bytes())["pooled"]["400"]
        self.assertEqual(low["B"]["worst_trial"]["p999_ms"], "P1/11-B-400.json")
        self.assertTrue(low["guard"]["p99_ms"]["passed"])
        self.assertFalse(low["guard"]["p999_ms"]["passed"])

    def test_bad_high_rate_round_cannot_be_averaged_away(self):
        self.series()
        self.reports[self.periods[1]/"01-B-1200.json"]["status"] = "over_budget"
        self.assertEqual(self.invoke(), 1)
        result = json.loads(self.output.read_bytes())
        self.assertEqual(result["high_rate_candidate"], dict(trials=8, failed=1, failure_fraction=0.125))
        self.assertEqual(result["pooled"]["1200"]["pairs"], 8)

    def test_incomplete_never_pools_surviving_samples(self):
        self.series()
        self.reports[self.periods[0]/"09-A-400.json"]["status"] = "incomplete"
        self.assertEqual(self.invoke(), 1)
        result = json.loads(self.output.read_bytes())
        self.assertIsNone(result["pooled"]["400"])
        self.assertEqual(len(result["trials"]), 24)

    def test_partial_cannot_pass_even_when_all_existing_pairs_met_limits(self):
        self.series((12, 4))
        self.assertEqual(self.invoke(), 1)
        result = json.loads(self.output.read_bytes())
        self.assertEqual(result["coverage"], "partial")
        self.assertEqual(result["period_counts"], [12, 4])
        self.assertFalse(result["passed"])

    def test_unpaired_prefix_gap_and_repeated_period(self):
        self.series((3,))
        self.assertEqual(self.invoke(self.periods[0]), 1)
        self.assertIsNone(json.loads(self.output.read_bytes())["pooled"]["1200"])
        with self.assertRaisesRegex(ValueError, "Repeated period"):
            paired.evaluate(self.periods[:1]*2, Path("A"), Path("B"), self.compiler)
        (self.periods[0]/"02-B-1200.json").rename(self.root/"omitted")
        with self.assertRaisesRegex(ValueError, "without gaps"):
            paired.evaluate(self.periods[:1], Path("A"), Path("B"), self.compiler)

    def test_duplicate_rows_shifted_epoch_overlap_and_inconsistent_provenance(self):
        self.series()
        path = self.periods[1]/"04-B-1200.json"
        original = self.reports[path]
        for change in (dict(origin=202), dict(index=202, origin=203), dict(index=202, origin=203, client=1),
                       dict(source="X"),
                       dict(change=dict(compiler_sha256="changed")), dict(change=dict(database_location="elsewhere"))):
            self.reports[path] = dict(original, **change)
            with self.subTest(change=change), self.assertRaises(SystemExit) as failure:
                self.invoke()
            self.assertEqual(failure.exception.code, 2)
            self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
