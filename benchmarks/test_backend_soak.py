"""Exercise StoreApi workload validation and failure paths without a server."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import redirect_stderr
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import backend_soak as soak


def summary():
    def histogram():
        return dict(upper_bounds=[0, 16, 2**64 - 1], counts=[1, 2, 0], max=10)

    return dict(schema=2, heap_count=3, events=[], object_header_bytes=32,
                max_heap_bytes=200, max_live_after_gc=100, task_reuse_limit_bytes=0,
                max_task_retained_bytes=0, max_retained_bytes=0, reuse_limit_bytes=0,
                pause_ns=histogram(), safepoint_wait_ns=histogram(),
                totals=dict(alloc_count=5, allocated_bytes=340, payload_bytes=180, collections=3,
                            fresh_bytes=340, reused_bytes=0, reclaimed_bytes=322, disposed_bytes=18,
                            transferred_in=68, transferred_out=68, pause_ns=16, safepoint_wait_ns=17))


class Validation(unittest.TestCase):
    def test_gc_accounting_and_histograms(self):
        soak.check_summary(summary(), "stress")
        for section, key, bad in [
            (None, "schema", 1), (None, "events", [{}]), (None, "heap_count", 1),
            (None, "max_task_retained_bytes", 1), (None, "max_live_after_gc", 201),
            ("totals", "alloc_count", 6), ("totals", "transferred_out", 67),
            ("totals", "fresh_bytes", 341), ("totals", "disposed_bytes", 0),
            ("totals", "reclaimed_bytes", -1), ("totals", "pause_ns", 8),
            ("pause_ns", "max", 0), ("pause_ns", "counts", [0, 2, 0]),
            ("safepoint_wait_ns", "counts", [0, 2, 1]),
            ("safepoint_wait_ns", "upper_bounds", [0, 0, 2**64 - 1]),
        ]:
            case = summary()
            (case[section] if section else case)[key] = bad
            with self.subTest(section=section, key=key), self.assertRaises(soak.Failure):
                soak.check_summary(case, "normal")
        case = summary()
        case["totals"].update(fresh_bytes=308, reused_bytes=32)
        with self.assertRaisesRegex(soak.Failure, "Reuse"):
            soak.check_summary(case, "stress")

    def test_rolling_growth_and_idle_limits(self):
        args = SimpleNamespace(max_growth_mib=2, max_handle_growth=4)
        samples = [dict(phase="load", rss_bytes=n * soak.MIB, handles=10)
                   for n in [6, 5, 6, 100, 8, 5, 5, 5]]
        samples.append(dict(phase="idle", rss_bytes=5 * soak.MIB, handles=8))
        rss = soak.check_growth(samples, args)["rss_bytes"]
        self.assertEqual(rss["peak"], 100 * soak.MIB)
        self.assertEqual(rss["max_growth"], 2 * soak.MIB)
        samples[4]["rss_bytes"] += 1
        with self.assertRaisesRegex(soak.Failure, "rss_bytes"):
            soak.check_growth(samples, args)
        samples[4]["rss_bytes"] -= 1
        samples[-1]["handles"] = 15
        with self.assertRaisesRegex(soak.Failure, "handles"):
            soak.check_growth(samples, args)

    def test_hard_rss_budget_catches_one_spike(self):
        args = SimpleNamespace(max_rss_mib=64)
        with patch.object(soak, "resident_bytes", return_value=64 * soak.MIB + 1), \
             patch.object(soak, "handle_count", return_value=7), \
             patch.object(soak, "disk_sizes", return_value={}), \
             self.assertRaisesRegex(soak.Failure, "RSS"):
            soak.sample(dict(samples=[], disk={}), 1, 0, "ready", args, Path("test.db"))

    def test_progress_is_atomic_exclusive_and_bounded(self):
        with TemporaryDirectory() as directory:
            path = Path(directory, "status.json")
            progress = soak.Progress(path)
            with self.assertRaises(FileExistsError):
                soak.Progress(path)
            for i in range(10):
                progress.publish(phase="load", completed_waves=i, sample={"rss_bytes": 100 + i})
                self.assertEqual(json.loads(path.read_bytes())["completed_waves"], i)
            self.assertLess(path.stat().st_size, 512)
            previous = path.read_bytes()
            with patch.object(soak.os, "replace", side_effect=PermissionError), self.assertRaises(PermissionError):
                progress.publish(completed_waves=11)
            self.assertEqual(path.read_bytes(), previous)
            path.write_bytes(b"replaced externally")
            with self.assertRaisesRegex(soak.Failure, "outside this run"):
                progress.publish(completed_waves=12)
            self.assertEqual(path.read_bytes(), b"replaced externally")
            self.assertEqual(list(path.parent.iterdir()), [path])

    def test_interrupted_load_keeps_last_complete_progress(self):
        with TemporaryDirectory() as directory, redirect_stderr(StringIO()):
            status = Path(directory, "progress.json")
            output = Path(directory, "report.json")
            argv = ["runner", "--output", str(output), "--progress", str(status)]

            def interrupt(args, result, progress):
                progress.publish(phase="load", completed_waves=51)
                raise KeyboardInterrupt()

            with patch.object(soak.sys, "argv", argv), patch.object(soak, "bench", side_effect=interrupt):
                self.assertEqual(soak.main(), 1)
            self.assertFalse(json.loads(output.read_bytes())["verified"])
            snapshot = json.loads(status.read_bytes())
            self.assertEqual(snapshot["state"], "failed")
            self.assertEqual(snapshot["completed_waves"], 51)
            self.assertEqual(snapshot["failure"], "KeyboardInterrupt")

    def test_wal_peak_includes_transient_growth_and_missing_sidecar(self):
        args = SimpleNamespace(max_wal_mib=1)
        disk = {}
        with TemporaryDirectory() as directory:
            db = Path(directory, "my.data.db")
            wal = Path(directory, "my.data.db-wal")
            db.write_bytes(b"1234")
            self.assertEqual(soak.disk_sizes(db, args, disk), dict(db_bytes=4, wal_bytes=0))
            wal.write_bytes(b"x" * soak.MIB)
            soak.disk_sizes(db, args, disk)
            db.write_bytes(b"12345678")
            wal.write_bytes(b"x")
            soak.disk_sizes(db, args, disk)
            self.assertEqual(disk["wal_bytes"]["peak"], soak.MIB)
            self.assertEqual(disk["db_bytes"]["max_growth"], 4)
            wal.write_bytes(b"x" * (soak.MIB + 1))
            with self.assertRaisesRegex(soak.Failure, "WAL outside budget"):
                soak.disk_sizes(db, args, disk)
            self.assertEqual(disk["wal_bytes"]["max_growth"], soak.MIB + 1)

    def test_deadline_kills_only_the_running_child_and_stops_timer(self):
        for active in (True, False):
            child = Mock()
            child.poll.return_value = None if active else 0
            with patch.object(soak, "Timer") as timer:
                if active:
                    with self.assertRaisesRegex(soak.Failure, "deadline"):
                        with soak.deadline(child, 5):
                            timer.call_args.args[1]()
                    child.kill.assert_called_once()
                else:
                    with soak.deadline(child, 5):
                        timer.call_args.args[1]()
                    child.kill.assert_not_called()
                timer.return_value.cancel.assert_called_once()
                timer.return_value.join.assert_called_once()

    def test_process_reuse_limits(self):
        case = summary()
        case.update(process_reuse_limit_bytes=4096, peak_process_retained_bytes=2048,
                    final_process_retained_bytes=0, process_reuse_denied_bytes=123)
        soak.check_summary(case, "normal", 4096)
        for key, value in [("process_reuse_limit_bytes", 0), ("peak_process_retained_bytes", 4097),
                           ("final_process_retained_bytes", 1), ("process_reuse_denied_bytes", -1)]:
            with self.subTest(key=key), self.assertRaises(soak.Failure):
                soak.check_summary(dict(case, **{key: value}), "normal", 4096)
        case.update(process_reuse_limit_bytes=0, peak_process_retained_bytes=0, process_reuse_denied_bytes=0)
        soak.check_summary(case, "stress", 4096)
        with self.assertRaises(soak.Failure):
            soak.check_summary(summary(), "normal", 4096)

    def test_status_mix_rate_and_nearest_rank(self):
        statuses = {200: 14, 201: 4, 204: 4, 400: 4, 404: 4, 409: 6}
        latency = {8000: 1, 400: 17, 100: 18}
        result = soak.metrics(latency, statuses, 2, clients=2, waves=2)
        self.assertEqual(result["requests_per_second"], 18)
        self.assertEqual(result["success_per_second"], 11)
        self.assertEqual((result["p50_us"], result["p95_us"], result["p99_us"]), (100, 400, 8000))
        with self.assertRaisesRegex(soak.Failure, "latency"):
            soak.metrics({100: 35}, statuses, 2, clients=2, waves=2)
        statuses.update({409: 5, 503: 1})
        with self.assertRaisesRegex(soak.Failure, "Status mix"):
            soak.metrics(latency, statuses, 2, clients=2, waves=2)

    def test_multiple_winners_and_duplicate_ids_fail_even_if_replies_look_valid(self):
        class Writer:
            def __init__(self, winner, row):
                self.winner, self.row = winner, row

            def send(self, verb, path, expected, body=None):
                if verb == "PUT" and path == "/notes/1":
                    return (200 if self.winner else 409), None
                if verb == "POST" and 201 in expected:
                    return 201, {"id": self.row}

        with ThreadPoolExecutor(2) as pool:
            for second, error in [(Writer(True, 3), "winner|winning"), (Writer(False, 2), "IDs")]:
                with self.assertRaisesRegex(soak.Failure, error):
                    soak.wave(pool, [Writer(True, 2), second], 0)

    def test_transport_content_and_connection_limits(self):
        session = soak.Session(0)
        conn = session.conn = Mock()
        response = conn.getresponse.return_value
        response.getheader.return_value = "application/json"

        def send():
            session.send("GET", "/health", {200: soak.HEALTH})

        for status, payload, category in [(503, b"{}", "status"), (200, b"bad", "content"),
                                          (200, b'{"ok":1}', "content")]:
            response.status, response.read.return_value = status, payload
            with self.assertRaises(soak.Failure) as exc:
                send()
            self.assertEqual(exc.exception.category, category)
        for error, category in [(TimeoutError(), "timeout"), (ConnectionResetError(), "transport")]:
            conn.request.side_effect = error
            with self.assertRaises(soak.Failure) as exc:
                send()
            self.assertEqual(exc.exception.category, category)
        conn.request.side_effect = None
        conn.sock = None
        response.read.return_value = b'{"ok":true}'
        with self.assertRaisesRegex(soak.Failure, "Keep-Alive"):
            send()
        session.count = 999
        send()
        self.assertEqual(len(session.timings), 1)

    def test_cli_and_nonzero_failure_report(self):
        with TemporaryDirectory() as directory, redirect_stderr(StringIO()):
            output = Path(directory, "result.json")
            args = ["--output", str(output)]
            for flags in [["--seconds", "0"], ["--slots", "2"], ["--workers", "0"], ["--clients", "1"],
                          ["--waves-per-second", "0"], ["--seconds", "86400", "--waves-per-second", "1000"],
                          ["--progress", str(output)], ["--progress", str(output / "inner.json")],
                          ["--progress", directory], ["--deadline-seconds", "0"], ["--max-wal-mib", "0"],
                          ["--profile-load", "--summary"], ["--profile-load", "--max-p99-ms", "1"],
                          ["--profile-load", "--min-requests-per-second", "1"],
                          ["--process-reuse-bytes", "-1"], ["--process-reuse-bytes", "16777217"],
                          ["--max-growth-mib", "-1"], ["--min-requests-per-second", "0"]]:
                with self.assertRaises(SystemExit):
                    soak.parse_args(args + flags)
            failure = soak.Failure("drain", "timeout")
            with patch.object(soak.sys, "argv", ["runner", *args]), patch.object(soak, "bench", side_effect=failure):
                self.assertEqual(soak.main(), 1)
            result = json.loads(output.read_bytes())
            self.assertFalse(result["verified"])
            self.assertEqual(result["failure"], {"category": "drain", "message": "timeout"})
            with self.assertRaises(SystemExit):
                soak.parse_args(args)


if __name__ == "__main__":
    unittest.main()
