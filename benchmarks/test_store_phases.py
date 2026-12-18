"""Offline writer time slicing and evidence checks."""

from contextlib import redirect_stderr
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import store_phases as phases
from store_writer_probe import Batch, Receipt, backend


def trace():
    batches = [Batch(1, 1, 1, 16, 1, 2, 0, -20, None, None, -18, -16, -14, -12, -11, -10),
               Batch(2, 2, 2, 16, 2, 0, 2, 10, 12, 18, 20, 23, 27, 47, 48, 50),
               Batch(3, 4, 17, 16, 16, 4, 0, 80, None, None, 85, 90, 95, 105, 110, 120),
               Batch(4, 20, 1, 16, 1, 2, 0, 120, None, None, 125, 130, 135, 145, 150, 155)]
    receipts = [Receipt(i, 0, 0, 0, i+50, 160) for i in range(1, 21)]
    return dict(batches=batches, receipts=receipts, overwritten=0)


class Phases(unittest.TestCase):
    def test_storage_is_charged_to_commit_start_once(self):
        data = trace()
        data["storage"] = dict(samples=[
            [b.commit_ns, b.committed_ns, 1, n, 0, 0, 0, 0, 2, 1, 0]
            for n, b in enumerate(data["batches"], 1)
        ])
        t = phases.WriterTimeline(data, 1)
        before = t.window(0, 27)["storage_by_commit_start"]
        self.assertIsNone(before["slowest"])
        self.assertEqual(before["wal_sync_calls"], 0)
        first = t.window(27, 30)["storage_by_commit_start"]
        self.assertEqual(first["wal_sync_ns"], 2)
        self.assertEqual(first["remaining_ns"], 17)
        self.assertEqual(t.window(30, 47)["storage_by_commit_start"]["commit_ns"], 0)
        total = t.window(0, 170)["storage_by_commit_start"]
        self.assertEqual((total["commit_ns"], total["wal_sync_ns"], total["write_ns"]), (40, 9, 3))
        self.assertEqual(total["slowest"]["batch_id"], 2)
        self.assertNotIn("storage_by_commit_start", phases.WriterTimeline(trace(), 1).window(0, 170))

    def test_disjoint_intersections_allocate_wait_once(self):
        t = phases.WriterTimeline(trace(), 1)
        w = t.window(11, 30)
        self.assertEqual(w["phase_ns"], dict(pre_begin=3, wait=6, begin=3, sql=4,
                                             commit=3, pre_reply=0, reply=0, gap=0))
        self.assertEqual((w["wait_attempts"], w["timer_rejections"]), (1, 1))
        self.assertEqual(w["coverage"], "full")
        self.assertEqual(t.window(30, 40)["phase_ns"]["commit"], 10)
        self.assertEqual(t.window(30, 40)["batches"], 0)
        self.assertEqual(t.window(50, 80)["phase_ns"]["gap"], 30)
        with self.assertRaises(backend.Failure):
            t.window(10, 10)

    def test_counter_edges_and_available_seventeenth_command(self):
        t = phases.WriterTimeline(trace(), 1)
        self.assertEqual(t.window(10, 95)["full_batches"], 0)
        group = t.window(95, 120)
        self.assertEqual((group["full_batches"], group["ready_gt_16"], group["count_ge_17"]), (1, 1, 0))
        self.assertEqual(group["queued_17_before_commit"], 1)
        t.queued[19] = 95
        self.assertEqual(t.window(95, 120)["queued_17_before_commit"], 0)
        self.assertEqual(t.window(120, 155)["queued_17_before_commit"], 0)

    def test_windows_conserve_every_phase_without_warmup_or_final_gap(self):
        t = phases.WriterTimeline(trace(), 1)
        total = t.window(0, 170)
        self.assertEqual((total["covered_ns"], total["uncovered_ns"]), (145, 25))
        self.assertEqual(total["coverage"], "partial")
        self.assertEqual(total["phase_ns"]["gap"], 30)
        self.assertEqual(total["batches"], 3)
        pieces = [t.window(i, i+10) for i in range(0, 170, 10)]
        for k, value in total["phase_ns"].items():
            self.assertEqual(value, sum((w["phase_ns"] or {}).get(k, 0) for w in pieces))

    def test_missing_prefix_and_empty_measurement(self):
        data = trace()
        data.update(batches=data["batches"][2:], overwritten=2)
        t = phases.WriterTimeline(data, 1)
        self.assertTrue(t.window(20, 90)["intersects_lost_prefix"])
        self.assertFalse(t.window(80, 90)["intersects_lost_prefix"])
        self.assertIsNone(t.window(0, 80)["phase_ns"])
        self.assertEqual(t.window(0, 80)["coverage"], "none")
        self.assertEqual(t.window(79, 81)["covered_ns"], 1)
        data.update(batches=[], overwritten=0)
        self.assertEqual(phases.WriterTimeline(data, 1).window(0, 10)["coverage"], "none")

    def test_final_reply_outside_http_windows_is_reported_separately(self):
        data = dict(trace(), run_id="test", report_sha256="test", epoch_ns=1000)
        report = dict(settings=dict(clients=1))
        window = dict(start_ns=0, end_ns=153, released=20, issued=20, completed=20,
                      dropped=0, completed_rps=1, mean_inflight=1, queue_end=0, inflight_end=0)
        trial = dict(status="ok", settings=report["settings"], windows_100ms=[window],
                     completed=20, dropped=0, queue={}, worst_3s=None)
        with patch.object(phases.writer, "verify", return_value=(report, data)), \
                patch.object(phases.tail, "analyze", return_value=trial), patch.object(phases, "digest"):
            result = phases.analyze(Path("diagnostic.json"))
        self.assertEqual(result["total"]["covered_ns"], result["windows_100ms"][0]["covered_ns"])
        self.assertEqual(result["after_http"]["covered_ns"], 2)
        self.assertEqual(result["after_http"]["phase_ns"]["reply"], 2)

    def test_sidecars_verified_before_analysis_or_output(self):
        with TemporaryDirectory() as directory:
            report, client, out = (Path(directory)/name for name in ("t.json", "t.client.json", "out.json"))
            client.touch()
            with patch.object(phases.writer, "verify", side_effect=backend.Failure("writer", "invalid")) as replay, \
                    patch.object(phases.tail, "analyze") as analyze, redirect_stderr(StringIO()):
                with self.assertRaises(SystemExit):
                    phases.main([str(report), "--output", str(out)])
                self.assertEqual(replay.call_args.args[1], report.with_suffix(".writer.json"))
                self.assertEqual(replay.call_args.args[2].client_sidecar, client)
                analyze.assert_not_called()
                self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main()
