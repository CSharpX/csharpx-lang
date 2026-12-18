"""Offline checks for the policy-independent WAL count probe."""

from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
from io import StringIO
import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import store_sync_counts as counts
from store_sync_counts import fixed, storage
from test_store_wal_queue import fixture
from test_store_writer_probe import example


class SyncCountsTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        path, compiler = fixture(root)
        self.report = json.loads(path.read_bytes())
        sidecar = json.loads(path.with_suffix(".writer.json").read_bytes())
        self.samples = list(map(storage.Sample._make, sidecar["storage"]["samples"]))
        self.commits = [counts.Commit(b[0], b[1], b[4], b[12], b[13]) for b in sidecar["batches"]]
        self.output = root / "trial.sync.json"
        self.args = ["--compiler", str(compiler)]

    def measure(self, args, work, report, database):
        # Simulate binary records from the helper while exercising the real
        # source, fixed-arrival, SQL and VFS checks during capture and replay.
        report.update(self.report)
        report["sources_sha256"] = {k: fixed.digest(p) for k, p in fixed.sources(args.project).items()}
        epoch = report["epoch_ns"]
        (work / "commits.bin").write_bytes(b"".join(
            struct.pack("=4q", b.first_id, b.count, b.commit_ns + epoch, b.committed_ns + epoch)
            for b in self.commits))
        (work / "storage-probe.bin").write_bytes(b"".join(
            struct.pack("=11q", s.first_ns + epoch, s.last_ns + epoch, *s[2:]) for s in self.samples))

    def capture(self):
        with patch.object(fixed, "measure", self.measure), redirect_stdout(StringIO()):
            counts.main([*self.args, "--rate", "4", "--seconds", "1", "--clients", "1", "--slots", "1",
                         "--output", str(self.output)])
        return json.loads(self.output.read_bytes())

    def reject(self, *flags, mode="--verify"):
        with redirect_stderr(StringIO()), self.assertRaises(SystemExit) as exc:
            counts.main([*self.args, mode, str(self.output), *flags])
        self.assertEqual(exc.exception.code, 2)

    def test_round_trip_excludes_warmup_and_counts_each_sync(self):
        data = self.capture()
        expected = data["summary"]
        self.assertEqual((expected["warmups"], expected["writes"], expected["commits"]), (1, 4, 4))
        self.assertEqual((expected["wal_sync_calls"], expected["multi_wal_sync_commits"]), (8, 4))
        self.assertEqual(expected["wal_sync_ns"], 749_000_001)
        self.assertEqual(expected["max_commit_wal_ns"], 600_000_000)
        buf = StringIO()
        with redirect_stdout(buf):
            counts.main([*self.args, "--verify", str(self.output), "--rate", "4"])
        self.assertEqual(json.loads(buf.getvalue()), expected)
        self.reject("--rate", "1200")
        self.reject("--compiler", str(self.output))
        self.reject("--database-dir", str(self.output.parent))
        self.reject(mode="--output")
        self.assertEqual(self.output.read_bytes(), counts.serialize(data))

    def test_reject_changed_capture_or_source(self):
        data = self.capture()
        for field in ("summary", "source", "trace", "incomplete", "duplicate"):
            bad = deepcopy(data)
            if field == "summary":
                bad["summary"]["wal_sync_calls"] -= 1
            elif field == "source":
                bad["original_sha256"]["StoreApi/Notes.csxx"] = "0" * 64
            elif field == "trace":
                bad["storage"]["samples"][1][9] += 1
            elif field == "incomplete":
                bad["arrival"]["complete"] = False
            raw = counts.serialize(bad)
            if field == "duplicate":
                raw = b'{"summary":{},' + raw[1:]
            self.output.write_bytes(raw)
            with self.subTest(field=field):
                self.reject()

    def test_reject_rehashed_invalid_schema_or_missing_machine(self):
        data = self.capture()
        for key, value in (("schema", True), ("platform", "")):
            bad = deepcopy(data)
            bad["arrival"][key] = value
            raw = counts.serialize([bad["arrival"], bad["commits"], bad["storage"]["samples"]])
            bad["capture_sha256"] = counts.sha256(raw).hexdigest()
            self.output.write_bytes(counts.serialize(bad))
            self.reject()

    def test_private_staging_preserves_candidate_and_rejects_unmatched_anchors(self):
        root = self.output.parent
        project = root / "candidate/StoreApi"
        project.mkdir(parents=True)
        for name, path in fixed.sources(fixed.ROOT / "examples/StoreApi").items():
            if name.startswith("StoreApi/"):
                (project / path.name).write_bytes(path.read_bytes())
        notes = project / "Notes.csxx"
        candidate = b"// Private policy\n" + notes.read_bytes()
        notes.write_bytes(candidate)
        with TemporaryDirectory() as work:
            source, metadata = counts.prepare(Path(work), project)
            self.assertEqual(notes.read_bytes(), candidate)
            self.assertEqual(metadata["original_sha256"]["StoreApi/Notes.csxx"], fixed.digest(notes))
            self.assertIn("SyncProbe.SyncBegin(results[0], count);", (source / notes.name).read_text())
        notes.write_bytes(candidate.replace(b'db.Execute("COMMIT");', b'Commit(db);'))
        with TemporaryDirectory() as work, self.assertRaisesRegex(counts.Failure, "anchor"):
            counts.prepare(Path(work), project)
        (project.parent / "CSharpX.Routing").mkdir()
        with TemporaryDirectory() as work, self.assertRaisesRegex(counts.Failure, "routing"):
            counts.prepare(Path(work), project)

    def test_reject_wrong_order_bounds_counts_or_failed_native_calls(self):
        for field in (dict(batch_id=0), dict(count=17), dict(first_id=1), dict(commit_ns=0),
                      dict(committed_ns=self.commits[1].committed_ns + 10_000_000)):
            commits = self.commits.copy()
            commits[1] = commits[1]._replace(**field)
            with self.subTest(field=field), self.assertRaises(counts.Failure):
                counts.validate(self.report, commits, self.samples)
        for samples in (self.samples[:-1], self.samples[::-1],
                        [self.samples[0]._replace(errors=1), *self.samples[1:]]):
            with self.assertRaises(counts.Failure):
                counts.validate(self.report, self.commits, samples)
        # Keep the VFS inside the writer wrapper but outside native SQLite.
        self.samples[1] = self.samples[1]._replace(first_ns=self.commits[1].commit_ns)
        with self.assertRaisesRegex(counts.Failure, "native COMMIT"):
            counts.validate(self.report, self.commits, self.samples)

    def test_grouped_replies_join_by_id_even_when_arrival_order_differs(self):
        report, batches, _ = example()
        commits = [counts.Commit(b.batch_id, b.first_id, b.count, b.commit_ns, b.committed_ns) for b in batches]
        samples = [storage.Sample(b.commit_ns + 100, b.committed_ns - 100, 1, 100, 0, 0, 0, 0, 2, 200, 0)
                   for b in batches]
        report["sqlite_trace"]["groups"]["commit"]["total_ns"] = sum(b.committed_ns - b.commit_ns for b in batches)
        rows = report["rows"]
        rows.reverse()
        counts.validate(report, commits, samples)
        # Preserve the set of IDs but bind two receipts to the wrong groups.
        a, b = rows[0], rows[-1]
        rows[0], rows[-1] = a._replace(note_id=b.note_id), b._replace(note_id=a.note_id)
        with self.assertRaisesRegex(counts.Failure, "outside HTTP request"):
            counts.validate(report, commits, samples)


if __name__ == "__main__":
    unittest.main()
