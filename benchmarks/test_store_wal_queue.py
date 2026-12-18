"""Offline WAL replay fixtures. No native binary, database or server is run."""

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import store_wal_queue as queue
from store_wal_queue import MS, Timeline, writer
from store_writer_probe import backend, fixed


def sql_group(rows):
    return dict(calls=len(rows), first_ns=rows[0][0] if rows else 0,
                total_ns=sum(r[1] for r in rows), over_100ms=sum(r[1] > 100 * MS for r in rows),
                slowest=sorted(rows, key=lambda r: -r[1]))


def fixture(root, calls=2, releases_ms=(0, 250, 500, 750)):
    """One serial seed, four arrivals, two qualifying batches and a late drain."""
    epoch = fixed.NS
    settings = dict(rate=4, seconds=1, clients=1, slots=1, workers=4, backlog=4,
                    sqlite_tail=True, passive_checkpoint=False)
    rows, batches, receipts, samples = [], [], [], []
    # Each tuple represents issue time, writer COMMIT duration, aggregate WAL xSync.
    specs = [(-100, 70, 55 * MS), (110, 700, 600 * MS), (835, 60, 50 * MS),
             (915, 70, 50 * MS + 1), (1000, 60, 49 * MS)]
    for i, (issue, duration, wal) in enumerate(specs, 1):
        t = issue * MS
        start = t + 5 * MS
        end = start + duration * MS
        batches.append(writer.Batch(i, i, 1, 16, 1, 2, 0, t + MS, None, None, t + 2 * MS,
                                    t + 3 * MS, start, end, end + MS, end + 2 * MS))
        receipts.append(writer.Receipt(i, t + 1, t + 2, t + 3, t + 4, end + 3 * MS))
        samples.append(writer.storage.Sample(start + 2 * MS, end - 2 * MS, calls, wal, 1, MS,
                                             0, 0, 2, MS, 0))
        if i > 1:
            due = (i - 2) * 250 * MS
            rows.append(fixed.Row(due, releases_ms[i - 2] * MS, t, end + 5 * MS, 0, "ok", i))

    groups = {kind: sql_group([]) for kind in backend.SQL_KINDS}
    groups["begin"] = sql_group([[epoch + b.begin_ns, MS] for b in batches])
    groups["write"] = sql_group([[epoch + b.sql_ns, MS] for b in batches])
    groups["commit"] = sql_group([[epoch + b.commit_ns + 1, b.committed_ns - b.commit_ns - 2,
                                   epoch + b.begin_ns, 1] for b in batches])
    trace = dict(schema=1, groups=groups)
    seed = [epoch - 100 * MS, epoch - 20 * MS]
    compiler = root / "compiler.fixture"
    compiler.write_bytes(b"fixture hash only")
    project = writer.prepare(root, trace_storage=True)
    report = dict(schema=1, settings=settings, flags=fixed.FLAGS, columns=list(fixed.Row._fields),
                  rows=rows, summary=fixed.summarize(rows, settings), verified=True, complete=True,
                  runner_sha256=fixed.digest(Path(fixed.__file__)), drivers_sha256=fixed.dependencies(),
                  sources_sha256={k: fixed.digest(p) for k, p in fixed.sources(project).items()},
                  compiler_sha256=fixed.digest(compiler), binary_sha256="b" * 64,
                  compiler="fixture", python="fixture", platform="fixture", input_sha256=fixed.inputs(4),
                  timing_gate=fixed.timing_gate({}, {}), checkpoint_required=False,
                  database_location=backend.database_location(None), drained_requests=6,
                  sqlite=dict(integrity="ok", rows=5), epoch_ns=epoch, seed_ns=seed,
                  sqlite_trace=trace, overlap_ns=fixed.overlap(trace, seed, epoch, rows, 5))
    path = root / "trial.json"
    path.write_bytes(writer.serialize(report))
    sidecar = writer.sidecar(report, writer.digest(path), "offline", batches, receipts, samples)
    path.with_suffix(".writer.json").write_bytes(writer.serialize(sidecar))
    return path, compiler


class WindowTests(unittest.TestCase):
    def test_ties_out_of_order_issues_and_early_peak(self):
        # The first issue is for a later arrival. At t=4 a release and an
        # issue cancel out, so the instantaneous queue never reaches three.
        timeline = Timeline([fixed.Row(0, 1, 8, 10, 0, "ok", 3),
                             fixed.Row(1, 2, 4, 5, 1, "ok", 1),
                             fixed.Row(2, 4, 6, 8, 1, "ok", 2)])
        w = queue.window(timeline, 1, 8)
        self.assertEqual(w["start"], dict(at_ns=1, pending=1, in_flight=0))
        self.assertEqual(w["pending_peak"], dict(at_ns=2, pending=2, in_flight=0))
        self.assertEqual(w["end"], dict(at_ns=8, pending=0, in_flight=1))
        self.assertEqual((w["released"], w["issued"], w["completed"]), (2, 3, 2))
        self.assertEqual(w["pending_nonempty_ns"], 7)
        self.assertEqual(queue.window(timeline, 4, 4)["pending_nonempty_ns"], 0)
        self.assertEqual(queue.snapshot(timeline, 10)["pending"], 0)
        self.assertIsNone(queue.snapshot(timeline, 11))
        self.assertIsNone(queue.snapshot(timeline, -1))

    def test_multiple_disjoint_ranges_and_zero_duration_issue(self):
        timeline = Timeline([fixed.Row(0, 0, 0, 0, 0, "ok", 1),
                             fixed.Row(1, 1, 3, 4, 0, "ok", 2),
                             fixed.Row(5, 5, 7, 9, 0, "ok", 3)])
        w = queue.window(timeline, 0, 9)
        self.assertEqual(w["pending_nonempty_ns"], 4)
        self.assertEqual(w["pending_peak"]["at_ns"], 1)
        self.assertEqual(w["start"]["in_flight"], 0)
        with self.assertRaises(ValueError):
            queue.window(timeline, 0, 10)

    def test_floor_uses_full_run_nearest_ranks(self):
        stalls = [dict(single_sync_floor=dict(releases=2, pending=1))]
        floors = [300 * MS, 200 * MS] + [0] * 998
        observed = fixed.distribution([350 * MS] * 1000)
        result = queue.floor_summary(stalls, floors, observed)["scheduled"]
        self.assertEqual((result["p99_ms"], result["p999_ms"], result["max_ms"]), (0, 200, 300))
        with self.assertRaisesRegex(ValueError, "exceeds observed"):
            queue.floor_summary(stalls, floors, dict(observed, p999_ms=199))


class ReplayTests(unittest.TestCase):
    def setUp(self):
        self.load_fixture()

    def load_fixture(self, **options):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path, compiler = fixture(Path(tmp.name), **options)
        self.sidecar = self.path.with_suffix(".writer.json")
        self.output = self.path.with_suffix(".queue.json")
        self.args = [str(self.path), "--compiler", str(compiler)]

    def run_cli(self, *flags):
        buf = StringIO()
        with redirect_stdout(buf):
            queue.main([*self.args, *flags])
        return json.loads(buf.getvalue())

    def rejected(self, *flags):
        with redirect_stderr(StringIO()), self.assertRaises(SystemExit) as exc:
            queue.main([*self.args, "--output", str(self.output), *flags])
        self.assertEqual(exc.exception.code, 2)
        self.assertFalse(self.output.exists())

    def test_replay_threshold_warmup_offsets_and_elapsed_times(self):
        result = self.run_cli()
        self.assertEqual(result["report_sha256"], writer.digest(self.path))
        self.assertEqual(result["writer_sha256"], writer.digest(self.sidecar))
        self.assertEqual((result["measured_batches"], result["slow_wal_batches"]), (4, 2))
        first, late = result["stalls"]
        self.assertEqual((first["batch_id"], late["batch_id"]), (2, 4))
        self.assertEqual(first["commit"]["elapsed_ns"], 700 * MS)
        self.assertEqual(first["vfs_window"]["elapsed_ns"], 696 * MS)
        self.assertEqual(first["vfs"]["wal_sync_ns"], 600 * MS)
        self.assertEqual(first["vfs"]["wal_sync_calls"], 2)
        self.assertIsNone(first["single_sync_floor"])
        self.assertEqual(result["single_sync_floor"]["batches"], 0)
        self.assertEqual(result["single_sync_floor"]["scheduled"]["max_ms"], 0)
        self.assertEqual(first["wal_pending_overlap_ns"], dict(minimum=467 * MS, maximum=563 * MS))
        self.assertEqual(first["before"]["pending"], 1)
        self.assertEqual(first["commit"]["start"]["pending"], 0)
        self.assertEqual(first["commit"]["end"]["pending"], 3)
        self.assertEqual(first["after"]["pending"], 1)
        self.assertIsNone(late["after"])
        self.assertEqual(self.run_cli("--threshold-ms", "600")["stalls"], [])
        self.assertIsNone(self.run_cli("--context-ms", "200")["stalls"][0]["before"])

    def test_single_sync_floors_across_disjoint_stalls(self):
        # Distinct offers released together at 510 ms have different due times.
        # A late release at 950 ms belongs to the second stall alone.
        self.load_fixture(calls=1, releases_ms=(0, 510, 510, 950))
        result = self.run_cli()
        first, last = (s["single_sync_floor"] for s in result["stalls"])
        self.assertEqual((first["start_ns"], first["end_ns"]), (213 * MS, 717 * MS))
        self.assertEqual((first["releases"], first["pending"]), (2, 1))
        self.assertEqual(first["observed_before_end"],
                         dict(at_ns=717 * MS - 1, pending=2, in_flight=1))
        self.assertEqual((last["releases"], last["pending"]), (1, 0))
        floor = result["single_sync_floor"]
        self.assertEqual((floor["batches"], floor["releases"], floor["pending_peak"]), (2, 3, 1))
        self.assertEqual(floor["scheduled"], fixed.distribution([0, 207 * MS, 207 * MS, 22 * MS + 1]))
        self.assertEqual(floor["observed_scheduled"], json.loads(self.path.read_bytes())["summary"]["scheduled"])
        self.assertEqual(self.run_cli("--threshold-ms", "600")["single_sync_floor"]["releases"], 0)

    def test_exact_boundaries_late_release_and_empty_guaranteed_interval(self):
        self.load_fixture(calls=1, releases_ms=(0, 250, 710, 750))
        data = json.loads(self.sidecar.read_bytes())
        io = data["storage"]["samples"][1]
        # Guaranteed interval (250, 710) excludes releases at both ends.
        io[:4] = [165 * MS, 795 * MS, 1, 545 * MS]
        self.sidecar.write_bytes(writer.serialize(data))
        first = self.run_cli()["stalls"][0]
        self.assertEqual(first["single_sync_floor"]["releases"], 0)
        # A release at 710 ms remains outside even though it was due at 500 ms.
        io[3] -= MS
        self.sidecar.write_bytes(writer.serialize(data))
        self.assertEqual(self.run_cli()["single_sync_floor"]["releases"], 0)
        io[3] = 315 * MS
        self.sidecar.write_bytes(writer.serialize(data))
        self.assertIsNone(self.run_cli()["stalls"][0]["single_sync_floor"])

    def test_reject_response_before_commit_or_previous_write_in_interval(self):
        self.load_fixture(calls=1)
        data = json.loads(self.sidecar.read_bytes())
        for index, value in ((3, 716 * MS), (6, 2)):
            report = json.loads(self.path.read_bytes())
            report["rows"][1][index] = value
            with self.assertRaisesRegex(ValueError, "writer order or response"):
                queue.analyze(report, data, 50 * MS, 100 * MS)

    def test_queue_can_grow_outside_vfs_and_zero_lower_bound_is_inconclusive(self):
        data = json.loads(self.sidecar.read_bytes())
        # The final arrival at 750 ms falls after the last VFS call but
        # inside COMMIT. The WAL calls can fit before or after 250 ms.
        io = data["storage"]["samples"][1]
        io[1], io[3] = 746 * MS, 100 * MS
        self.sidecar.write_bytes(writer.serialize(data))
        first = self.run_cli()["stalls"][0]
        self.assertEqual(first["commit"]["end"]["pending"], 3)
        self.assertEqual(first["vfs_window"]["end"]["pending"], 2)
        self.assertEqual(first["wal_pending_overlap_ns"], dict(minimum=0, maximum=100 * MS))

    def test_no_overwrite(self):
        args = [*self.args, "--output", str(self.output)]
        queue.main(args)
        original = self.output.read_bytes()
        self.assertEqual(json.loads(original), self.run_cli())
        with redirect_stderr(StringIO()), self.assertRaises(SystemExit):
            queue.main(args)
        self.assertEqual(self.output.read_bytes(), original)

    def test_invalid_limits_compiler_digest_and_report_binding(self):
        self.rejected("--threshold-ms", "-1")
        self.rejected("--context-ms", "0")
        self.rejected("--compiler", str(self.sidecar))
        self.path.write_bytes(self.path.read_bytes() + b" ")
        self.rejected()

    def test_reject_untraced_partial_or_inconsistent_vfs(self):
        original = self.sidecar.read_bytes()
        for key in ("legacy", "overwritten", "missing", "misaligned", "invalid_sum", "errors"):
            with self.subTest(key=key):
                data = json.loads(original)
                samples = data["storage"]["samples"]
                if key == "legacy":
                    data["schema"] = "store-writer-probe-v1"
                    del data["storage"]
                elif key == "overwritten":
                    data["overwritten"] = 1
                elif key == "missing":
                    samples.pop()
                elif key == "misaligned":
                    samples.reverse()
                elif key == "invalid_sum":
                    samples[1][3] = 700 * MS
                else:
                    samples[1][-1] = 1
                self.sidecar.write_bytes(writer.serialize(data))
                self.rejected()

    def test_reject_rehashed_invalid_schema_or_missing_identity(self):
        raw = self.path.read_bytes()
        data = json.loads(self.sidecar.read_bytes())
        for key in ("schema", "sqlite_trace", "compiler", "platform", "python"):
            with self.subTest(key=key):
                report = json.loads(raw)
                if key == "sqlite_trace":
                    report[key]["schema"] = True
                else:
                    report[key] = True if key == "schema" else ""
                self.path.write_bytes(writer.serialize(report))
                data["report_sha256"] = writer.digest(self.path)
                data["run_id"] = data["report_sha256"][:16]
                self.sidecar.write_bytes(writer.serialize(data))
                self.rejected()

    def test_duplicate_field_rejected_even_if_last_value_is_valid(self):
        self.sidecar.write_bytes(b'{"overwritten":42,' + self.sidecar.read_bytes()[1:])
        self.rejected()

    def test_reject_drops_even_if_clock_data_is_present(self):
        report = json.loads(self.path.read_bytes())
        data = json.loads(self.sidecar.read_bytes())
        report["complete"] = False
        with self.assertRaisesRegex(ValueError, "complete arrival"):
            queue.analyze(report, data, 0, 100 * MS)


if __name__ == "__main__":
    unittest.main()
