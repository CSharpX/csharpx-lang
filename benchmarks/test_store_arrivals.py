"""Deterministic schedule, accounting, replay and durability checks."""

from contextlib import closing, redirect_stderr, redirect_stdout
from copy import deepcopy
from io import StringIO
import json
from pathlib import Path
from queue import Queue
import sqlite3
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import store_arrivals as fixed
from store_arrivals import NS, Row, backend


def settings(rate=2, clients=2, trace=False):
    return dict(rate=rate, seconds=1, clients=clients, slots=clients, workers=4,
                backlog=4 * clients, sqlite_tail=trace, passive_checkpoint=False)


def pair():
    return [Row(0, 1, 2, 4, 0, "ok", 4), Row(NS // 2, NS // 2, NS // 2, NS, 1, "ok", 3)]


def sample():
    project = fixed.ROOT / "examples/StoreApi"
    rows = pair()
    report = dict(schema=1, settings=settings(), rows=rows, columns=list(Row._fields), flags=fixed.FLAGS,
                  runner_sha256=fixed.digest(Path(fixed.__file__)), drivers_sha256=fixed.dependencies(),
                  sources_sha256={key: fixed.digest(p) for key, p in fixed.sources(project).items()},
                  input_sha256=fixed.inputs(2), compiler_sha256="a" * 64, binary_sha256="b" * 64,
                  summary=fixed.summarize(rows, settings()), verified=True, complete=True,
                  timing_gate=fixed.timing_gate({}, {}), checkpoint_required=False,
                  database_location=backend.database_location(None),
                  drained_requests=5, sqlite=dict(rows=4, integrity="ok"))
    return json.loads(json.dumps(report)), project


def invoke(*args):
    with patch.object(sys, "argv", ["store_arrivals.py", *map(str, args)]), \
            redirect_stdout(StringIO()), redirect_stderr(StringIO()):
        fixed.main()


class Arrivals(unittest.TestCase):
    def test_overrun_does_not_shift_deadlines_or_retry_full_queue(self):
        # First wake misses one entire arrival interval. The next deadlines
        # must remain unchanged, even after the bounded FIFO fills up.
        pending = Queue(2)
        rows = [None] * 4
        times = iter([5, 5, 5, 5 + NS // 2, 5 + NS // 2, 5 + 3 * NS // 4])
        fixed.schedule(pending, rows, 4, lambda: next(times), lambda _: None)
        self.assertEqual(pending.get_nowait(), (0, 0, 0, 5))
        self.assertEqual(pending.get_nowait(), (1, NS // 4, NS // 2, 5))
        self.assertEqual(rows[2:], [Row(NS // 2, NS // 2), Row(3 * NS // 4, 3 * NS // 4)])

    def test_lag_includes_queueing_and_drain(self):
        rows = [Row(0, 1, NS, 2 * NS, 0, "ok", 2), Row(NS // 2, NS)]
        s = fixed.summarize(rows, settings(clients=1))
        self.assertEqual((s["scheduled"]["p999_ms"], s["issued_latency"]["p999_ms"]), (2000, 1000))
        self.assertEqual((s["overdue"], s["dropped"], s["completed"], s["goodput_rps"]), (1, 1, 1, 0.5))

    def test_faults_are_not_goodput(self):
        rows = [Row(0, 0, 0, 2000, 0, "timeout"), Row(NS // 2, NS // 2)]
        s = fixed.summarize(rows, settings())
        self.assertIsNone(s["scheduled"])
        self.assertEqual((s["dropped"], s["faults"], s["issued"], s["error_fraction"]), (1, 1, 1, 1))

    def test_nearest_rank_over_1000_samples(self):
        rows = [Row(i * 1000000, i * 1000000, i * 1000000, i * 1000000 + i + 1, 0, "ok", i + 2)
                for i in range(1000)]
        timings = fixed.summarize(rows, settings(rate=1000, clients=1))["scheduled"]
        self.assertEqual((timings["p99_ms"], timings["p999_ms"]), (0.000990, 0.000999))

    def test_opt_in_gates_include_queue_delay(self):
        rows = [Row(0, 1, NS, 2 * NS, 0, "ok", 2)]
        summary = fixed.summarize(rows, settings(1, 1))
        self.assertIsNone(fixed.timing_gate(summary, {})["passed"])
        limits = dict(max_p99_ms=2000, max_p999_ms=2000, max_dispatch_p99_ms=1000)
        self.assertTrue(fixed.timing_gate(summary, limits)["passed"])
        self.assertEqual(len(fixed.timing_gate(summary, {k: v - 1 for k, v in limits.items()})["failures"]), 3)
        for bad in (0, -1, float("inf"), float("nan")):
            with self.assertRaises(backend.Failure):
                fixed.timing_gate(summary, dict(max_p99_ms=bad))

    def test_gate_rejects_drops_even_if_remaining_samples_are_fast(self):
        rows = [pair()[0]._replace(note_id=3), Row(NS // 2, NS // 2)]
        summary = fixed.summarize(rows, settings())
        self.assertFalse(fixed.timing_gate(summary, dict(max_p999_ms=9999))["passed"])
        summary.update(dropped=0, scheduled=None)
        self.assertFalse(fixed.timing_gate(summary, dict(max_p99_ms=9999))["passed"])

    def test_replay_recomputes_gate_separately_from_correctness(self):
        report, project = sample()
        gate = fixed.timing_gate(report["summary"], dict(max_p999_ms=1))
        report["timing_gate"] = gate
        self.assertFalse(gate["passed"])
        fixed.verify(report, project)
        gate["passed"] = True
        with self.assertRaises(backend.Failure):
            fixed.verify(report, project)

    def test_numeric_flags_cannot_replace_boolean_verdicts(self):
        report, project = sample()
        for key in ("complete", "verified", "checkpoint_required"):
            with self.assertRaises(backend.Failure):
                fixed.verify({**report, key: int(report[key])}, project)
        for limit in (1, 1000):
            gate = fixed.timing_gate(report["summary"], dict(max_p999_ms=limit))
            gate["passed"] = int(gate["passed"])
            with self.assertRaises(backend.Failure):
                fixed.verify({**report, "timing_gate": gate}, project)

    def test_reject_invalid_intervals_and_ids(self):
        a, b = pair()
        for cases in ([a], [a, b._replace(note_id=a.note_id)], [a, b._replace(due_ns=2)],
                      [a, b._replace(issue_ns=0)], [a._replace(end_ns=NS), b._replace(client=0)],
                      [a._replace(result="dropped"), b]):
            with self.assertRaises(backend.Failure):
                fixed.summarize(cases, settings())

    def test_clocks_and_background_overlap(self):
        groups = {}
        for name in backend.SQL_KINDS | {"checkpoint"}:
            calls = dict(begin=[[101, 1], [201, 1]], write=[[102, 1], [202, 1]],
                         commit=[[205, 4, 201, 1], [103, 1, 101, 1]], checkpoint=[[198, 24]]).get(name, [])
            groups[name] = dict(calls=len(calls), first_ns=min((c[0] for c in calls), default=0),
                                total_ns=sum(c[1] for c in calls), over_100ms=0, slowest=calls)
        trace = dict(schema=1, groups=groups)
        rows = [Row(0, 0, 0, 12, 0, "ok", 2)]
        self.assertEqual(fixed.overlap(trace, [100, 110], 200, rows, 2), dict(commit=[4], checkpoint=[12]))
        with self.assertRaises(backend.Failure):
            fixed.overlap(trace, [1010, 1100], 200, rows, 2)
        groups["commit"]["slowest"][0][2] = 199
        with self.assertRaises(backend.Failure):
            fixed.overlap(trace, [100, 110], 200, rows, 2)

    def test_checkpoint_evidence_is_opt_in_and_survives_replay(self):
        report, project = sample()
        with self.assertRaises(backend.Failure):
            fixed.verify(report, project, require_checkpoint=True)
        config = dict(settings(1, 1, trace=True), passive_checkpoint=True)
        rows = [Row(0, 0, 0, 12, 0, "ok", 2)]
        groups = {k: dict(calls=0, first_ns=0, total_ns=0, over_100ms=0, slowest=[])
                  for k in backend.SQL_KINDS}
        for kind, first, calls in [("begin", 101, [[101, 1], [201, 1]]),
                                   ("write", 102, [[102, 1], [202, 1]]),
                                   ("commit", 103, [[103, 1, 101, 1], [205, 1, 201, 1]])]:
            groups[kind].update(calls=2, first_ns=first, total_ns=2, slowest=calls)
        report.update(settings=config, rows=rows, input_sha256=fixed.inputs(1), drained_requests=3,
                      summary=fixed.summarize(rows, config), sqlite=dict(integrity="ok", rows=2),
                      sqlite_trace=dict(schema=1, groups=groups), seed_ns=[100, 110], epoch_ns=200,
                      overlap_ns=dict(commit=[1]))
        fixed.verify(report, project)
        with self.assertRaisesRegex(backend.Failure, "No passive checkpoint"):
            fixed.verify(report, project, require_checkpoint=True)
        report["checkpoint_required"] = True
        with self.assertRaisesRegex(backend.Failure, "No passive checkpoint"):
            fixed.verify(report, project)
        # A maintenance call can finish after the final measured reply.
        groups["checkpoint"] = dict(calls=1, first_ns=209, total_ns=9, over_100ms=0, slowest=[[209, 9]])
        report["overlap_ns"]["checkpoint"] = [3]
        fixed.verify(report, project)

    def test_reject_inverted_clock_samples_without_adjusting_them(self):
        first, second = pair()
        with self.assertRaisesRegex(backend.Failure, "Invalid request timestamps"):
            fixed.summarize([first._replace(release_ns=11_852_002), second], settings())
        with self.assertRaisesRegex(backend.Failure, "early dispatch"):
            fixed.summarize([Row(0, second.release_ns + 1), second], settings())

    def test_pin_historical_clock_to_its_original_runner(self):
        report, project = sample()
        old = {**report["drivers_sha256"], "backend_soak.py": fixed.LEGACY_BACKEND}
        for runner in (fixed.LEGACY_RUNNER, fixed.SERIES_RUNNER):
            fixed.verify({**report, "runner_sha256": runner, "drivers_sha256": old}, project)
            with self.assertRaises(backend.Failure):
                fixed.verify({**report, "runner_sha256": runner}, project)
        with self.assertRaises(backend.Failure):
            fixed.verify({**report, "drivers_sha256": old}, project)

    def test_offline_replay_rejects_modified_inputs_and_summaries(self):
        raw, project = sample()
        fixed.verify(raw, project)
        for key, value in [("input_sha256", "0" * 64), ("verified", False), ("complete", False),
                           ("drained_requests", 4), ("summary", {}), ("drivers_sha256", {}),
                           ("sqlite", dict(rows=3, integrity="ok"))]:
            with self.assertRaises(backend.Failure):
                fixed.verify({**raw, key: value}, project)
        changed = deepcopy(raw)
        changed["rows"][0][2] += 1
        with self.assertRaises(backend.Failure):
            fixed.verify(changed, project)

    def test_sql_checks_exact_id_and_text(self):
        with TemporaryDirectory() as folder:
            db = Path(folder) / "test.db"
            with closing(sqlite3.connect(db)) as sql:
                sql.execute("CREATE TABLE notes(id INTEGER PRIMARY KEY AUTOINCREMENT,text TEXT,revision INTEGER)")
                sql.executemany("INSERT INTO notes(text,revision) VALUES (?,1)",
                                [(fixed.note(i),) for i in (-1, -2, 1, 0)])
                sql.commit()
                self.assertEqual(fixed.audit(db, 2, pair())["rows"], 4)
                sql.execute("UPDATE notes SET text='different' WHERE id=4")
                sql.commit()
                with self.assertRaises(backend.Failure):
                    fixed.audit(db, 2, pair())

    def test_placement_validation_does_not_require_original_host(self):
        report, project = sample()
        report["database_location"] = dict(custom=True, drive="D:")
        fixed.verify(report, project)
        for value in (None, dict(custom=1, drive="D:"), dict(custom=True, drive="D:/private"),
                      dict(custom=True, drive="", path="/private")):
            with self.assertRaises(backend.Failure):
                fixed.verify({**report, "database_location": value}, project)

    def test_invalid_database_parent_and_offline_replay_create_nothing(self):
        with TemporaryDirectory() as folder:
            missing = Path(folder) / "missing"
            saved = Path(folder) / "trial.json"
            report, _ = sample()
            saved.write_text(json.dumps(report))
            for invalid in (missing, saved):
                with self.assertRaises(SystemExit):
                    invoke("--output", missing / "result.json", "--database-dir", invalid)
            with self.assertRaisesRegex(backend.Failure, "Different database placement"):
                invoke("--verify", saved, "--database-dir", missing)
            report["database_location"] = backend.database_location(missing)
            saved.write_text(json.dumps(report))
            invoke("--verify", saved, "--database-dir", missing)
            self.assertFalse(missing.exists())

    def test_isolated_database_cleanup_and_gate_failure(self):
        with TemporaryDirectory() as folder:
            parent = Path(folder, "private directory")
            parent.mkdir()
            old = parent / "notes.db"
            old.write_bytes(b"untouched")

            def simulate(args, work, report, storage):
                self.assertEqual(storage.parent, parent.resolve())
                self.assertFalse(work.is_relative_to(parent.resolve()))
                for suffix in ("", "-wal", "-shm"):
                    (storage / ("notes.db" + suffix)).write_bytes(b"temporary")
                if args.output.stem == "error":
                    raise OSError(f"Failed to open {storage}")
                trial, _ = sample()
                trial["compiler_sha256"] = fixed.digest(args.compiler)
                trial["timing_gate"] = fixed.timing_gate(trial["summary"], args.limits)
                trial["database_location"] = report["database_location"]
                report.update(trial)

            for outcome in ("success", "error", "gate"):
                saved = Path(folder, outcome + ".json")
                args = ("--output", saved, "--database-dir", parent, "--compiler", sys.executable)
                with patch.object(fixed, "measure", simulate):
                    if outcome == "error":
                        with self.assertRaises(backend.Failure):
                            invoke(*args)
                    elif outcome == "gate":
                        with self.assertRaises(SystemExit):
                            invoke(*args, "--max-p999-ms", 1)
                        with self.assertRaises(SystemExit):
                            invoke("--verify", saved, "--database-dir", parent)
                    else:
                        invoke(*args)
                        invoke("--verify", saved, "--database-dir", parent)
                self.assertNotIn(parent.name, saved.read_text())
                self.assertEqual(json.loads(saved.read_bytes())["database_location"], backend.database_location(parent))
                self.assertEqual(list(parent.iterdir()), [old])
                self.assertEqual(old.read_bytes(), b"untouched")

    def test_settings_bounds(self):
        fixed.validate(settings())
        for key, val in (("workers", 0), ("clients", 4), ("seconds", 0), ("backlog", -1)):
            with self.assertRaises(backend.Failure):
                fixed.validate({**settings(), key: val})
        with self.assertRaises(backend.Failure):
            fixed.validate({**settings(50000), "seconds": 6})


if __name__ == "__main__":
    unittest.main()
