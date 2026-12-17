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


def sqlite_trace():
    trace = soak.SqliteTrace()
    trace.seed = (100, 190)
    trace.spans = [(200, 500, dict(race=(100, 210, 310), read=(40, 230, 270)))]
    groups = {}
    trace.report = dict(schema=1, groups=groups)
    for kind, rows in {
        "other": [[30, 8]],
        "read": [[220, 40]] + [[410 + i, 1] for i in range(7)],
        "write": [[125, 1]] + [[340 + i, 1] for i in range(10)],
        "begin": [[110, 1], [210, 1], [275, 1]] + [[330 + 10 * i, 1] for i in range(4)],
        "commit": [[230, 40, 210, 2], [285, 35, 275, 2], [130, 10, 110, 1]] +
                  [[335 + 10 * i, 1, 330 + 10 * i, n] for i, n in enumerate([2, 2, 1, 1])],
        "control": [[390 + i, 1] for i in range(8)],
    }.items():
        groups[kind] = dict(calls=len(rows), first_ns=min(r[0] for r in rows),
                            total_ns=sum(r[1] for r in rows), over_100ms=0, slowest=rows)
    return trace


class Validation(unittest.TestCase):
    @unittest.skipUnless(soak.sys.platform == "darwin", "Darwin clock")
    def test_trace_clock_includes_sleep_without_adjustments(self):
        import time
        before = time.clock_gettime_ns(time.CLOCK_MONOTONIC_RAW)
        tick = soak.trace_clock()
        after = time.clock_gettime_ns(time.CLOCK_MONOTONIC_RAW)
        self.assertLessEqual(before, tick)
        self.assertLessEqual(tick, after)

    def test_database_workspace_owns_only_its_child(self):
        with TemporaryDirectory() as directory:
            parent = Path(directory).resolve()
            marker = parent / "notes.db"
            marker.write_text("existing")
            with soak.database_workspace(None, parent) as work:
                self.assertEqual(work, parent)
            with self.assertRaises(KeyboardInterrupt):
                with soak.database_workspace(parent, parent) as storage:
                    self.assertEqual(storage.parent, parent)
                    self.assertFalse(any(storage.iterdir()))
                    for suffix in ("", "-wal", "-shm"):
                        (storage / ("notes.db" + suffix)).touch()
                    raise KeyboardInterrupt()
            self.assertEqual(list(parent.iterdir()), [marker])
            self.assertEqual(marker.read_text(), "existing")
            with redirect_stderr(StringIO()):
                for invalid in (marker, parent / "absent"):
                    with self.assertRaises(SystemExit):
                        soak.parse_args(["--output", str(parent / "report"), "--database-dir", str(invalid)])

    def test_database_location_is_portable_and_private(self):
        self.assertFalse(soak.database_location(None)["custom"])
        parent = Mock()
        for drive, expected in [("d:", "D:"), ("", ""), (r"\\private\share", "")]:
            parent.resolve.return_value.drive = drive
            location = soak.database_location(parent)
            self.assertEqual(location, dict(custom=True, drive=expected))
            self.assertTrue(soak.valid_database_location(location))
        for bad in (None, {}, {"custom": 1, "drive": "C:"}, {"custom": True, "drive": "/secret"},
                    {"custom": False, "drive": "", "directory": "hidden"}):
            self.assertFalse(soak.valid_database_location(bad))

    def test_custom_database_failure_reports_hide_paths(self):
        with TemporaryDirectory() as directory, redirect_stderr(StringIO()) as err:
            parent = Path(directory)
            out, status = parent / "result.json", parent / "status.json"
            argv = ["soak", "--output", str(out), "--progress", str(status), "--database-dir", directory]
            with patch.object(soak.sys, "argv", argv), \
                 patch.object(soak, "bench", side_effect=PermissionError(directory)):
                self.assertEqual(soak.main(), 1)
            result = json.loads(out.read_bytes())
            self.assertEqual(result["database_location"], soak.database_location(parent))
            self.assertNotIn("database_dir", result["settings"])
            self.assertEqual(result["failure"]["category"], "PermissionError")
            for data in (str(result), str(json.loads(status.read_bytes())), err.getvalue()):
                self.assertNotIn(parent.name, data)

    def test_write_gates_cover_each_timed_mode_only(self):
        with TemporaryDirectory() as directory:
            args = soak.parse_args(["--smoke", "--summary", "--output", str(Path(directory) / "out"),
                                    "--max-write-p99-ms", "1.25", "--max-write-p999-ms", "11"])
        # Upper bounds are inclusive. A distinct diagnostic summary has no
        # timings and contributes nothing to the gate.
        runs = [dict(workload="load", mode=mode, profiled=False,
                     load=dict(writes=dict(requests=104, p99_us=1250, p999_us=11000)))
                for mode in ("normal", "stress")]
        runs.append(dict(workload="summary", mode="normal", profiled=True))
        soak.check_timing_limits(args, runs)
        with self.assertRaisesRegex(soak.Failure, "Missing timed"):
            soak.check_timing_limits(args, runs[:1])
        writes = runs[1]["load"]["writes"]
        writes["p999_us"] = None
        with self.assertRaisesRegex(soak.Failure, "Missing stress write"):
            soak.check_timing_limits(args, runs)
        writes["p999_us"] = 12000
        runs[0]["load"]["writes"]["p99_us"] = 1251
        with self.assertRaisesRegex(soak.Failure, "normal.*1251 us.*stress.*12000 us"):
            soak.check_timing_limits(args, runs)

    def test_write_gate_failure_preserves_checked_results(self):
        with TemporaryDirectory() as directory, redirect_stderr(StringIO()):
            out = Path(directory) / "result.json"
            argv = ["soak", "--output", str(out), "--smoke", "--gc", "normal", "--max-write-p999-ms", "0.1"]

            def measured(args, result, progress):
                result["runs"] = [dict(workload="load", mode="normal", profiled=False,
                                       load=dict(writes=dict(requests=104, p999_us=101)),
                                       restart=dict(drained_requests=2), sqlite=dict(integrity="ok"))]

            with patch.object(soak.sys, "argv", argv), patch.object(soak, "bench", side_effect=measured):
                self.assertEqual(soak.main(), 1)
            result = json.loads(out.read_bytes())
            self.assertFalse(result["verified"])
            self.assertEqual(result["failure"]["category"], "latency")
            self.assertEqual(result["runs"][0]["sqlite"]["integrity"], "ok")
            self.assertEqual(result["runs"][0]["restart"]["drained_requests"], 2)

    def test_alternate_store_requires_a_project(self):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            args = ["--output", str(root / "result.json")]
            self.assertIsNone(soak.parse_args(args).store_project)
            args += ["--store-project", str(root)]
            with self.assertRaises(SystemExit), redirect_stderr(StringIO()):
                soak.parse_args(args)
            (root / "StoreApi.csxxproj").touch()
            self.assertEqual(soak.parse_args(args).store_project, root)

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

    def test_rare_tail_rank_is_not_the_maximum(self):
        self.assertEqual(soak.tail([(5, 999), (10, 1)], 1000)["p999_us"], 5)
        self.assertEqual(soak.tail([(5, 998), (10, 1)], 999)["p999_us"], 10)

    def test_window_preserves_a_clustered_tail_and_separates_client_gaps(self):
        def rows(start, n):
            return [(200, 5, start + 10_000 * i, start + 10_000 * i + 5_000) for i in range(n)]

        window = soak.Window(11)
        first, other = rows(1_000, 8), rows(4_000, 8)
        other[7] = (400, 100_001, 74_000, 100_075_000)
        first.extend(rows(100_095_000, 2))
        window.record([first, other], 0, 0.12, 0.10)
        for _ in range(9):
            window.record([rows(1_000, 10), rows(4_000, 8)], 0, 0.01, 0.10)
        result = window.finish(2, 20)
        self.assertEqual((result["first_wave"], result["last_wave"]), (11, 20))
        self.assertEqual(result["requests"], 180)
        self.assertEqual(result["p99_us"], 5)
        self.assertEqual((result["max_us"], result["over_100ms"], result["slow_waves"]), (101_000, 1, 1))
        self.assertEqual(result["phases"]["invalid"],
                         dict(requests=20, p99_us=101_000, p999_us=101_000, max_us=101_000, over_100ms=1))
        self.assertEqual(result["phases"]["health"]["requests"], 10)
        self.assertEqual((result["max_dispatch_us"], result["max_start_skew_us"]), (1, 3))
        self.assertEqual((result["max_client_gap_us"], result["max_probe_gap_us"]), (5, 20))
        with self.assertRaisesRegex(soak.Failure, "Missing race"):
            window.finish(2, 21)
        with self.assertRaisesRegex(soak.Failure, "Incomplete"):
            window.record([first, other[:-1]], 0, 0.01, 0.10)

    def test_slow_wave_and_sampling_do_not_shift_the_next_wave_budget(self):
        # Three measured waves at 4/s. Sampling after work takes 10 ms.
        # Only wave 2 exceeds its budget. It also retains a 100 ms outlier.
        args = SimpleNamespace(waves_per_second=4, warmup_seconds=3, seconds=1,
                               max_wal_mib=None, profile_load=False,
                               max_p99_ms=None, min_requests_per_second=None)
        clients = [Mock(timings=[], count=0), Mock(timings=[], count=0)]
        report = {}
        now = 0

        def advance(seconds):
            nonlocal now
            now += seconds

        def sample(*_):
            report["samples"].append({})
            advance(0.01)

        def wave(pool, clients, index):
            for i, client in enumerate(clients):
                codes = [409 if i else 200, 201, 200, 200, 409, 204, 404, 400]
                if not i:
                    codes.extend([200, 200])
                for code in codes:
                    us = 100_000 if index == 13 and code == 204 else 10
                    client.timings.append((code, us, 0, us * 1000))
            advance(0.30 if index == 13 else 0.245)

        with patch.object(soak, "perf_counter", side_effect=lambda: now), \
             patch.object(soak, "sleep", side_effect=advance), patch.object(soak, "wave", side_effect=wave), \
             patch.object(soak, "sample", side_effect=sample):
            soak.load(args, None, clients, 0, report, False, 0, None, Mock())
        self.assertEqual(report["slow_waves"], 1)
        self.assertEqual(report["load"]["requests"], 72)
        self.assertEqual(report["load"]["writes"]["requests"], 28)
        self.assertEqual(report["load"]["writes"]["p999_us"], 100_000)
        self.assertEqual(report["load"]["over_100ms"], 0)
        self.assertEqual(report["load"]["p99_us"], 100_000)
        self.assertAlmostEqual(report["load"]["seconds"], 3 * 0.255 + 0.31)
        self.assertAlmostEqual(sum(w["seconds"] for w in report["windows"]), report["load"]["seconds"])

    def test_sql_profile_requires_matching_calls_hits_and_histograms(self):
        case = summary()
        groups = case["sqlite"] = {}
        for name, calls, misses in [("other", 2, 2), ("read", 8, 2), ("write", 11, 3), ("begin", 7, 1),
                                    ("commit", 7, 1), ("control", 8, 2)]:
            h = dict(case["pause_ns"], counts=[0, calls, 0], max=10)
            groups[name] = dict(calls=calls, cache_hits=calls - misses, total_ns=10 * calls, duration_ns=h)
        soak.check_sqlite_profile(case, 2, 1)
        with self.assertRaisesRegex(soak.Failure, "totals"):
            soak.check_sqlite_profile(case, 3, 1)
        groups["commit"]["cache_hits"] = 0
        with self.assertRaisesRegex(soak.Failure, "reuse"):
            soak.check_sqlite_profile(case, 2, 1)
        groups["commit"]["duration_ns"]["max"] = 0
        with self.assertRaisesRegex(soak.Failure, "duration"):
            soak.check_sqlite_profile(case, 2, 1)
        groups["commit"]["duration_ns"]["counts"][0] = 1
        with self.assertRaisesRegex(soak.Failure, "counts"):
            soak.check_sqlite_profile(case, 2, 1)

    def test_sqlite_tail_intersects_phase_peaks_and_counts_concurrent_time_once(self):
        windows = [dict(first_wave=1)]
        report = sqlite_trace().correlate(windows, 2, 1)
        commits = report["groups"]["commit"]
        self.assertNotIn("first_ns", commits)
        self.assertEqual(commits["slowest"][0], dict(
            offset_ns=30, duration_ns=40, writes=2, before_commit_ns=20, window_first_wave=1,
            overlapping_phase_peaks=["race", "read"]))
        self.assertEqual(commits["slowest"][2]["offset_ns"], -70)
        self.assertIsNone(commits["slowest"][2]["window_first_wave"])
        # The first 40 ns commit overlaps a 40 ns read by 30 ns. Only 25 ns
        # of the second commit fall inside the 100 ns peak request. Both
        # 1 ns BEGINs are inside the request and outside all other calls.
        self.assertEqual(windows[0]["sqlite_tail"], dict(
            peak_phase="race", request_ns=100, request_offset_ns=10, retained_overlap_ns=77,
            retained_commits=2, commit_overlap_ns=65))

    def test_background_checkpoint_crosses_a_window_without_charging_foreground(self):
        trace = sqlite_trace()
        trace.spans.append((540, 650, dict(create=(50, 550, 600))))
        trace.report["groups"]["checkpoint"] = dict(calls=1, first_ns=190, total_ns=380,
                                                    over_100ms=0, slowest=[[190, 380]])
        windows = [dict(first_wave=1), dict(first_wave=2)]
        trace.correlate(windows, 2, 1)
        self.assertEqual(windows[0]["sqlite_tail"]["retained_overlap_ns"], 77)
        self.assertEqual(windows[0]["sqlite_tail"]["checkpoint_overlap_ns"], 100)
        self.assertEqual(windows[1]["sqlite_tail"]["checkpoint_overlap_ns"], 20)
        self.assertEqual(windows[1]["sqlite_tail"]["retained_overlap_ns"], 0)
        self.assertFalse(soak.valid_sql_kinds(dict.fromkeys(soak.SQL_KINDS | {"unexpected"})))

    def test_sqlite_tail_rejects_mismatched_clocks_counts_and_unknown_payloads(self):
        rows = sqlite_trace().report["groups"]["commit"]["slowest"]
        for change in [
            dict(first_ns=99), dict(calls=8), dict(total_ns=90), dict(over_100ms=1),
            dict(sql="unexpected"), dict(slowest=rows[::-1]),
            dict(slowest=[[461, 40, 210, 2], *rows[1:]]),  # Outside measured windows
            dict(slowest=[[230, 40, 150, 2], *rows[1:]]),  # Crosses the boundary
            dict(slowest=[[230, 40, 210, 17], *rows[1:]]),  # Oversized group
            dict(slowest=[[230, 40, 210, 3], *rows[1:]]),  # One more write than issued
            dict(slowest=[[239, 40, 210, 2], *rows[1:]]),  # Overlapping transactions
            dict(slowest=[[230, 40, 210, 2, 10], *rows[1:]]),
        ]:
            trace = sqlite_trace()
            trace.report["groups"]["commit"].update(change)
            with self.subTest(change=change), self.assertRaises(soak.Failure):
                trace.correlate([dict(first_wave=1)], 2, 1)

    def test_sqlite_tail_bounds_and_cli(self):
        k = soak.SQL_TAIL_LIMIT
        group = dict(calls=1000, first_ns=1, total_ns=3000, over_100ms=0, slowest=[[i + 1, 3] for i in range(k)])
        soak.SqliteTrace.validate("read", group)
        group["slowest"].append([k + 1, 3])
        with self.assertRaises(soak.Failure):
            soak.SqliteTrace.validate("read", group)
        with TemporaryDirectory() as tmp:
            args = ["--output", str(Path(tmp, "out.json"))]
            self.assertFalse(soak.parse_args(args).sqlite_tail)
            self.assertTrue(soak.parse_args(args + ["--summary", "--sqlite-tail"]).sqlite_tail)
            with redirect_stderr(StringIO()), self.assertRaises(SystemExit):
                soak.parse_args(args + ["--profile-load", "--sqlite-tail"])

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
            for option in ("--max-write-p99-ms", "--max-write-p999-ms"):
                for value in ("0", "-1", "nan", "inf"):
                    with self.assertRaises(SystemExit):
                        soak.parse_args(args + [option, value])
                with self.assertRaises(SystemExit):
                    soak.parse_args(args + ["--profile-load", option, "1"])
            for flags in [["--seconds", "0"], ["--slots", "2"], ["--workers", "0"], ["--clients", "1"],
                          ["--waves-per-second", "0"], ["--seconds", "86400", "--waves-per-second", "1000"],
                          ["--progress", str(output)], ["--progress", str(output / "inner.json")],
                          ["--progress", directory], ["--deadline-seconds", "0"], ["--max-wal-mib", "0"],
                          ["--profile-load", "--summary"], ["--check-sqlite-profile"],
                          ["--profile-load", "--max-p99-ms", "1"],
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
