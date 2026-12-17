"""Offline queue, clock, accounting and single-trial budget regressions."""

from contextlib import redirect_stdout, redirect_stderr
from copy import deepcopy
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from zipfile import ZipFile

import analyze_store_tail as tail
from analyze_store_tail import NS, MS, Row, Timeline, fixed
from test_store_arrivals import sample


def report():
    data, _ = sample()
    data.update(platform="test", compiler="csxx test", python="test", epoch_ns=100, seed_ns=[10, 20])
    return data


def replace_rows(data, rows):
    s = fixed.summarize(rows, data["settings"])
    data.update(rows=[list(r) for r in rows], summary=s, verified=not s["dropped"], complete=not s["dropped"])
    data["sqlite"]["rows"] = s["completed"] + data["settings"]["clients"]


def invoke(*args):
    with redirect_stdout(StringIO()), redirect_stderr(StringIO()):
        return tail.main(list(map(str, args)))


class Events(unittest.TestCase):
    def test_wakeup_and_pickup_have_equal_end_to_end_but_different_queues(self):
        for release in (0, 200 * MS):
            data = report()
            replace_rows(data, [Row(t, t+release, t+200*MS, t+201*MS, 0, "ok", i+3)
                                for i, t in enumerate((0, NS // 2))])
            result = tail.analyze(data)
            p99 = {k: v["p99_ms"] for k, v in result["latency"].items()}
            self.assertEqual(p99, dict(release_lag=release / MS, pickup=200-release / MS,
                                       scheduled=201, dispatch_lag=200, issued_latency=1))
            self.assertEqual(result["queue"]["peak"], int(release == 0))
            self.assertEqual(result["inflight"]["occupancy_ns"], [699*MS, 2*MS, 0])

    def test_three_seconds_of_slow_completions_then_catchup(self):
        # A single client awaits a deterministic mock commit. Keep arrivals at
        # 100/s. From 1 s until 4 s the writer can only complete 50/s.
        end, rows = 0, []
        for i in range(700):
            due = i * 10 * MS
            start = max(due, end)
            end = start + (20 if NS <= start < 4*NS else 1) * MS
            rows.append(Row(due, due, start, end, 0, "ok", i+2))
        timeline = Timeline(rows)
        q, _ = timeline.sweep(1)
        self.assertEqual(timeline.window(NS, 4*NS)["completed"], 149)
        self.assertEqual(timeline.worst(7*NS)["completed"], 149)
        self.assertEqual(q["peak"], 150)
        self.assertEqual(q["peak_ns"], 3990 * MS)
        self.assertGreater(q["above_120_ns"], 0)
        self.assertLess(q["recovery_ns"], q["first_clear_ns"])
        self.assertEqual(q["recovery"], "confirmed")
        windows = timeline.windows(100*MS, 7*NS)
        trigger = timeline.trigger(windows)
        self.assertEqual(trigger["at_ns"], 2500*MS)
        self.assertEqual((trigger["start_ns"], trigger["end_ns"]), (500*MS, 6500*MS))
        self.assertTrue(all(500*MS <= t < 6500*MS for t, _, _ in trigger["events"]))
        self.assertEqual(sum(w["completed"] for w in windows), 700)

    def test_distinguish_first_clear_sustained_low_and_truncation(self):
        rows = [Row(0, 0, 100, 100, 0) for _ in range(61)]
        rows.extend(Row(200, 200, 300, 300, 0) for _ in range(13))
        for stop, state, recovery in ((NS+299, "unconfirmed", None), (NS+300, "confirmed", 300)):
            q, _ = Timeline(rows + [Row(stop, stop, stop, stop, 0)]).sweep(1)
            self.assertEqual((q["first_clear_ns"], q["recovery"], q["recovery_ns"]), (100, state, recovery))
            self.assertEqual(q["longest_nonempty_ns"], 100)

    def test_equal_timestamps_atomic_and_peak_resets_recovery(self):
        rows = [Row(0, 0, 50, 50, 0) for _ in range(61)]
        rows.extend(Row(2*NS, 2*NS, 2*NS+1, 2*NS+1, 0) for _ in range(62))
        rows.extend(Row(2*NS+1, 2*NS+1, 2*NS+1, 2*NS+1, 0) for _ in range(99))
        q, inflight = Timeline(rows).sweep(1)
        self.assertEqual((q["peak"], q["peak_ns"], q["first_clear_ns"]), (62, 2*NS, 1))
        self.assertEqual(q["recovery"], "unconfirmed")
        self.assertEqual(inflight["mean"], 0)

    def test_half_open_boundaries_and_reordered_replies(self):
        data = report()
        replace_rows(data, [Row(0, 0, 0, NS, 0, "ok", 4), Row(NS//2, NS//2, NS//2, NS//2, 1, "ok", 3)])
        trial = tail.analyze(data)
        a, b, drain = trial["windows_500ms"]
        self.assertEqual([w["completed"] for w in (a, b, drain)], [0, 1, 1])
        self.assertEqual((a["due"], b["due"], drain["due"]), (1, 1, 0))
        self.assertEqual((a["mean_inflight"], b["mean_inflight"], drain["mean_inflight"]), (1, 1, 0))
        self.assertEqual(trial["worst_sample"]["note_id"], 4)
        self.assertIsNone(trial["worst_3s"])
        with self.assertRaises(ValueError):
            Timeline([]).window(10, 10)

    def test_rolling_minimum_between_grid_points(self):
        timeline = Timeline([Row(t, t, t, t) for t in (123, 123, 3*NS+124)])
        window = timeline.worst(4*NS)
        self.assertEqual((window["start_ns"], window["completed"]), (124, 0))

    def test_strict_latency_thresholds(self):
        d = tail.distribution([100*MS, 250*MS, 500*MS, 500*MS+1])
        self.assertEqual((d["over_100ms"], d["over_250ms"], d["over_500ms"]), (3, 2, 1))
        self.assertEqual(d["fraction_over_500ms"], .25)


class Replay(unittest.TestCase):
    def test_corruption_is_rejected(self):
        data = report()
        for key, value in [("verified", 1), ("epoch_ns", 5), ("schema", True), ("drained_requests", 4),
                           ("columns", data["columns"][::-1]), ("rows", data["rows"][:1]), ("error", "failed"),
                           ("runner_sha256", "invalid"), ("input_sha256", "0"*64), ("sqlite", {}),
                           ("timing_gate", dict(passed=True, limits={}, failures=[]))]:
            with self.subTest(key=key), self.assertRaises((ValueError, fixed.backend.Failure)):
                tail.analyze({**data, key: value})
        for field, invalid in [(0, 1), (1, NS), (2, 0), (3, True), (4, 2), (5, "timeout"), (6, 3)]:
            trial = deepcopy(data)
            trial["rows"][0][field] = invalid
            with self.subTest(field=field), self.assertRaises(fixed.backend.Failure):
                tail.analyze(trial)
        data["summary"]["scheduled"]["p99_ms"] += 1
        with self.assertRaisesRegex(ValueError, "summary"):
            tail.analyze(data)

    def test_optional_gate_equal_bounds_and_unconfirmed_failures(self):
        trial = dict(settings=tail.TARGET.copy(), completed=144000, goodput_rps=1194,
                     latency=dict(scheduled=dict(p99_ms=100, p999_ms=150), dispatch_lag=dict(p99_ms=75)),
                     queue=dict(peak=120, recovery_ns=NS))
        self.assertEqual(tail.budget(trial), [])
        trial["settings"].update(sqlite_tail=False, passive_checkpoint=True)
        self.assertEqual(len(tail.budget(trial)), 2)
        trial["settings"].update(sqlite_tail=True, passive_checkpoint=False)
        trial["queue"].update(peak=121, recovery_ns=None)
        self.assertEqual(len(tail.budget(trial)), 2)
        trial["queue"].update(peak=61, recovery_ns=NS+1)
        self.assertEqual(len(tail.budget(trial)), 1)
        trial["queue"].update(peak=60, recovery_ns=None)
        self.assertEqual(tail.budget(trial), [])
        trial["settings"]["seconds"] = 15
        trial.update(goodput_rps=1193.99, completed=18000)
        trial["latency"]["scheduled"].update(p99_ms=101, p999_ms=151)
        trial["latency"]["dispatch_lag"]["p99_ms"] = 76
        self.assertEqual(len(tail.budget(trial)), 6)

    def test_preserve_recorded_gate_and_protect_input(self):
        data = report()
        data["timing_gate"] = fixed.timing_gate(data["summary"], dict(max_p99_ms=1))
        with TemporaryDirectory() as work:
            source, out = Path(work)/"input.json", Path(work)/"derived.json"
            original = json.dumps(data)
            source.write_text(original)
            self.assertEqual(invoke(source, "--output", out), 1)
            result = json.loads(out.read_bytes())
            self.assertEqual(result["counts"], {"over_budget": 1})
            self.assertGreater(result["trials"][0]["latency"]["scheduled"]["p99_ms"], 1)
            with self.assertRaises(SystemExit):
                invoke(source, "--output", source)
            self.assertEqual(source.read_text(), original)

    def test_failure_does_not_hide_siblings_or_permit_pooling(self):
        with TemporaryDirectory() as work:
            archive, out = Path(work)/"raw.zip", Path(work)/"derived.json"
            with ZipFile(archive, "w") as z:
                z.writestr("truncated.json", "{")
                z.writestr("duplicate.json", '{"schema":1,"schema":1}')
                z.writestr("complete.json", json.dumps(report()))
            self.assertEqual(invoke(archive, "--pool", "--output", out), 1)
            result = json.loads(out.read_bytes())
            self.assertEqual(result["counts"], {"invalid": 2, "ok": 1})
            self.assertIsNone(result["pooled"])
            self.assertFalse(result["passed"])
            self.assertEqual(invoke(archive, "--allow-drops"), 1)

    def test_pool_raw_samples_and_reject_different_settings_and_duplicate_inputs(self):
        with TemporaryDirectory() as work:
            a, b, out = (Path(work)/f"{name}.json" for name in ("a", "b", "derived"))
            data = report()
            a.write_text(json.dumps(data))
            replace_rows(data, [Row(0, 0, 0, 0, 0, "ok", 3), Row(NS//2, NS//2, NS//2, NS//2, 0, "ok", 4)])
            b.write_text(json.dumps(data))
            self.assertEqual(invoke(work, "--output", out, "--pool"), 0)
            result = json.loads(out.read_bytes())
            self.assertEqual(result["pooled"]["latency"]["scheduled"]["p99_ms"], 500)
            self.assertEqual(result["pooled"]["worst_trial"]["p99_ms"], a.name)
            self.assertEqual(invoke(a, a, "--pool"), 1)
            copy = Path(work) / "copy.json"
            copy.write_text(json.dumps(json.loads(a.read_bytes()), indent=2, sort_keys=True))
            self.assertEqual(invoke(a, copy, "--pool"), 1)
            self.assertEqual(result["trials"][0]["run_id"], fixed.digest(a)[:16])
            self.assertEqual(invoke(a, "--check-history"), 1)
            self.assertEqual(invoke(a, "--gate-1200"), 1)
            data["settings"]["workers"] += 1
            b.write_text(json.dumps(data))
            self.assertEqual(invoke(a, b, "--pool"), 1)
            self.assertEqual(invoke(a, b), 0)

    def test_gate_blocks_writer_instrumentation(self):
        data = report()
        data["sources_sha256"]["StoreApi/WriterProbe.csxx"] = "a" * 64
        reasons = tail.analyze(data, gate=True)["failures"]
        self.assertTrue(any("instrumentation" in item for item in reasons))

    def test_drops_never_pass_gate_or_produce_success_tails(self):
        data = report()
        replace_rows(data, [Row(0, 0, 5, 10, 0, "ok", 3), Row(NS//2, NS//2)])
        with TemporaryDirectory() as work:
            a, out = Path(work)/"a.json", Path(work)/"derived.json"
            a.write_text(json.dumps(data))
            self.assertEqual(invoke(a), 1)
            self.assertEqual(invoke(a, "--allow-drops", "--output", out), 0)
            trial = json.loads(out.read_bytes())["trials"][0]
            self.assertEqual(trial["status"], "incomplete")
            self.assertNotIn("latency", trial)
            self.assertEqual(trial["queue"]["peak"], 1)
            self.assertEqual(trial["inflight"]["occupancy_ns"], [NS//2-5, 5, 0])
            self.assertEqual(trial["goodput_rps"], 1)
            self.assertTrue(all(w["scheduled"] is None for w in trial["windows_100ms"]))
            self.assertEqual(sum(w["dropped"] for w in trial["windows_500ms"]), 1)
            self.assertEqual(invoke(a, "--allow-drops", "--gate-1200"), 1)
            self.assertEqual(invoke(a, "--allow-drops", "--pool"), 1)
            data["timing_gate"] = fixed.timing_gate(data["summary"], dict(max_p99_ms=500))
            a.write_text(json.dumps(data))
            self.assertEqual(invoke(a, "--allow-drops"), 1)


if __name__ == "__main__":
    unittest.main()
