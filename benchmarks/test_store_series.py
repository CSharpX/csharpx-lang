"""Validate the order, single-variable comparisons and evidence of fixed-binary runs."""

from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import store_series as series
from store_arrivals import backend, digest


class Series(unittest.TestCase):
    def test_balanced_order_and_one_variable(self):
        for mode, key, value in (("clients", "clients", 64), ("fewer-clients", "clients", 16),
                                 ("workers", "workers", 8), ("single-worker", "workers", 1),
                                 ("volume", None, None), ("repeat", None, None)):
            for reverse, order in ((False, "ABBABAAB"), (True, "BAABABBA")):
                plan = list(series.plan(mode, reverse))
                self.assertEqual(len(plan), 16 if mode == "repeat" else 8)
                self.assertEqual("".join(name.split("-")[1] for name, *_ in plan),
                                 order * (2 if mode == "repeat" else 1))
                self.assertEqual(sum(s["rate"] == 1200 for _, s, _ in plan), 8)
                for name, settings, alternate in plan:
                    b = "-B-" in name
                    rate = int(name.split("-")[2])
                    expected = dict(rate=rate, backlog=rate, seconds=30 if rate == 400 else 15,
                                    clients=32, workers=4, slots=64, sqlite_tail=True, passive_checkpoint=False)
                    if key and b:
                        expected[key] = value
                    self.assertEqual(settings, expected)
                    self.assertIs(alternate, mode == "volume" and b)

    def test_sustained_plans_preserve_per_volume_rate_counts(self):
        for reverse, arms in [(False, "ABBABAAB"), (True, "BAABABBA")]:
            pair = list(series.plan("sustained-volume", reverse))
            self.assertEqual(len(pair), 24)
            for volume in (False, True):
                group = [s for _, s, other in pair if other is volume]
                self.assertEqual([s["rate"] for s in group], ([1200]*4 + [400]*2)*2)
                self.assertTrue(all(s["seconds"] == 120 and s["backlog"] == s["rate"]
                                    and s["clients"] == 32 and s["slots"] == 64 and s["workers"] == 4
                                    and s["sqlite_tail"] and not s["passive_checkpoint"] for s in group))
                single = list(series.plan("sustained", reverse))
                self.assertEqual([s for _, s, _ in single], group)
                self.assertFalse(any(other for _, _, other in single))
            actual = "".join(name.split("-")[1] for name, s, _ in pair if s["rate"] == 1200)
            self.assertEqual(actual, arms + arms[4:] + arms[:4])

    def test_sustained_verdict_keeps_every_round_and_refuses_overwrite(self):
        trials = [dict(name="first", status="ok", failures=[]),
                  dict(name="slow", status="over_budget", failures=["Queue peak exceeds 120"]),
                  dict(name="lost", status="incomplete", failures=["One dropped arrival"]),
                  dict(name="last", status="ok", failures=[])]
        out = self.folder / "verdict.json"
        with redirect_stdout(StringIO()):
            with self.assertRaisesRegex(backend.Failure, "2 of 4"):
                series.check_verdict(self.manifest, trials, out)
            with self.assertRaises(FileExistsError):
                series.check_verdict(self.manifest, trials[:1], out)
            series.check_verdict(self.manifest, trials[:1], None)
        data = json.loads(out.read_bytes())
        self.assertFalse(data["passed"])
        self.assertEqual(data["trials"], trials)

    def test_sustained_checks_require_explicit_placement_and_reject_drop_override(self):
        for extra in ([], ["--database-dir", str(self.folder), "--allow-drops"],
                      ["--database-dir", str(self.folder), "--verdict", str(self.folder/"trial/x.json")]):
            argv = ["store_series.py", "--mode", "sustained", "--output", str(self.folder/"trial"), *extra]
            with patch.object(series.sys, "argv", argv), patch.object(series.sys, "stderr", StringIO()):
                with self.assertRaises(SystemExit):
                    series.main()
            self.assertFalse((self.folder/"trial").exists())

    def test_sweep_does_not_skip_descending_trials(self):
        for reverse in (False, True):
            plan = list(series.plan("sweep", reverse))
            rates = sorted(series.SWEEP, reverse=reverse)
            self.assertEqual([s["rate"] for _, s, _ in plan], rates + rates[::-1])
            self.assertTrue(all(s["rate"] == s["backlog"] and s["seconds"] == 30
                                for _, s, _ in plan))

    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.args = SimpleNamespace(mode="smoke", reverse=False, verify=self.folder,
                                    project=None, compiler=None, alternate_dir=None,
                                    database_dir=None, allow_drops=False)
        self.manifest = dict(schema=1, series="test", reports=[], mode="smoke", reverse=False,
                             series_sha256=digest(Path(series.__file__)))
        series.write(self.folder / "plan.manifest", self.manifest)
        for index, (name, settings, _) in enumerate(series.plan("smoke", False), 1):
            data = dict(settings=settings, runner_sha256=digest(Path(series.fixed.__file__)),
                        platform="test", python="test", compiler_sha256="a"*64, binary_sha256="b"*64,
                        epoch_ns=100 * index, seed_ns=[100 * index - 5, 100 * index - 1],
                        rows=[[0, 1, 2, 94, 0, "ok", 33]], summary=dict(elapsed_ns=150, dropped=0),
                        database_location=dict(custom=False, drive="C:"))
            self.save(name, data)

    def save(self, name, data):
        path = self.folder / (name + ".json")
        path.write_text(json.dumps(data), encoding="utf-8")
        entries = self.manifest["reports"]
        if entries and entries[-1]["name"] == name:
            entries.pop()
        entries.append(dict(name=name, sha256=digest(path)))
        (self.folder / "results.manifest").write_text(json.dumps(self.manifest), encoding="utf-8")

    def replay(self):
        # Isolate cross-trial checks. The real native smoke run also verifies each report.
        with patch.object(series.fixed, "verify") as verify, redirect_stdout(StringIO()):
            series.replay(self.args)
            self.assertEqual(verify.call_count, 2)

    def test_reject_mixed_executables_placements_and_overlapping_epochs(self):
        self.replay()
        data = json.loads((self.folder / "02-B-64.json").read_bytes())
        for field, bad in (("binary_sha256", "c"*64), ("compiler_sha256", "d"*64),
                           ("runner_sha256", series.fixed.LEGACY_RUNNER),
                           ("database_location", dict(custom=False, drive="D:")),
                           ("seed_ns", [194, 199]), ("epoch_ns", 198), ("settings", {**data["settings"], "workers": 1})):
            with self.subTest(field=field):
                self.save("02-B-64", {**data, field: bad})
                with self.assertRaises(backend.Failure):
                    self.replay()

    def test_series_must_use_the_matching_arrival_clock(self):
        self.manifest["series_sha256"] = series.PRE_RAW_SERIES
        plan = dict(self.manifest, reports=[])
        (self.folder / "plan.manifest").write_text(json.dumps(plan), encoding="utf-8")
        (self.folder / "results.manifest").write_text(json.dumps(self.manifest), encoding="utf-8")
        with self.assertRaises(backend.Failure):
            self.replay()
        for entry in self.manifest["reports"]:
            path = self.folder / (entry["name"] + ".json")
            data = json.loads(path.read_bytes())
            data["runner_sha256"] = series.fixed.SERIES_RUNNER
            path.write_text(json.dumps(data), encoding="utf-8")
            entry["sha256"] = digest(path)
        (self.folder / "results.manifest").write_text(json.dumps(self.manifest), encoding="utf-8")
        self.replay()

    def test_reject_omitted_or_mutated_trials(self):
        self.args.reverse = True
        with self.assertRaises(backend.Failure):
            self.replay()
        self.args.reverse = False
        path = self.folder / "01-A-64.json"
        path.write_bytes(path.read_bytes() + b" ")
        with self.assertRaises(backend.Failure):
            self.replay()
        path.rename(path.with_suffix(".hidden"))
        with self.assertRaises(backend.Failure):
            self.replay()

    def test_require_acknowledgment_of_incomplete_probe(self):
        data = json.loads((self.folder / "02-B-64.json").read_bytes())
        data["summary"]["dropped"] = 1
        self.save("02-B-64", data)
        with self.assertRaises(backend.Failure):
            self.replay()
        self.args.allow_drops = True
        self.replay()


if __name__ == "__main__":
    unittest.main()
