"""Deterministic native writer trace, policy, clock and coverage tests."""

from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import store_writer_probe as writer
from store_writer_probe import Batch, Receipt, backend, fixed

MS = 1_000_000
EPOCH = fixed.NS


def example(warmups=16):
    batches, receipts, rows = [], [], []

    def add(first_ns, count, reason, timer=0):
        first = len(receipts) + 1
        wait_start = first_ns + 10 if timer else None
        wait_end = wait_start + 2 * MS if timer else None
        begin = (wait_end or first_ns) + 100
        commit = begin + 100
        committed = commit + 3 * MS
        batch = Batch(len(batches) + 1, first, count, 16, count, reason, timer,
                      first_ns, wait_start, wait_end, begin, begin + 20, commit,
                      committed, committed + 10, committed + 20)
        batches.append(batch)
        for n in range(first, first + count):
            entered = first_ns - 500 + (n - first) * 10
            receipts.append(Receipt(n, entered, entered + 1, entered + 2, entered + 3, committed + 50))
            if n > warmups:
                rows.append(fixed.Row(0, 0, entered - 10, committed + 100, n % 16, "ok", n))

    # Serial warmup fills the 16-entry history at the exact slow threshold.
    for i in range(warmups):
        add((i - warmups) * 5 * MS, 1, 2 if i < 16 else 6)
    add(MS, 2, 0, 1)
    add(10 * MS, 1, 0, 2)
    add(101 * MS, 16, 1)
    trace = dict(calls=len(batches), first_ns=EPOCH + batches[0].commit_ns,
                 slowest=[[EPOCH + b.commit_ns, 3 * MS, EPOCH + b.begin_ns, b.count] for b in batches])
    seed = EPOCH - warmups * 5 * MS
    report = dict(epoch_ns=EPOCH, seed_ns=[seed - MS, seed + 4 * MS], rows=rows,
                  settings=dict(clients=warmups, sqlite_tail=True, passive_checkpoint=False),
                  sqlite_trace=dict(groups=dict(commit=trace)), sqlite=dict(rows=len(receipts)),
                  summary=dict(elapsed_ns=200 * MS), complete=True)
    return report, batches, receipts


class WriterProbeTests(unittest.TestCase):
    def test_storage_trace_cross_checks_wal_sync_and_batch_identity(self):
        report, batches, receipts = example()
        raw = b"".join(struct.pack("=11q", EPOCH + b.commit_ns + 1, EPOCH + b.committed_ns - 1,
                                   1, MS, 1, 100, 0, 0, 3, 200, 0) for b in batches)
        samples = writer.storage.decode(raw, EPOCH)
        with patch.object(writer, "CAPACITY", 2):
            data = writer.sidecar(report, "a" * 64, None, batches, receipts, samples)
        self.assertEqual(data["schema"], "store-writer-probe-v2")
        self.assertEqual(data["overwritten"], 0)
        self.assertEqual(data["storage"]["samples"][0].first_ns, batches[0].commit_ns + 1)
        for bad in (b"", raw[1:]):
            with self.assertRaises(backend.Failure):
                writer.storage.decode(bad, EPOCH)
        for invalid in (samples[1:], samples[::-1]):
            with self.assertRaises(backend.Failure):
                writer.storage.validate(batches, invalid)
        # The writer clock alone would permit this. The native SQL clock
        # starts inside the generated wrapper, after the alleged first I/O.
        sql = report["sqlite_trace"]["groups"]["commit"]["slowest"][0]
        sql[0] += 10
        sql[1] -= 10
        with self.assertRaisesRegex(backend.Failure, "outside native SQL"):
            writer.sidecar(report, "a" * 64, None, batches, receipts, samples)
        for fields in (dict(first_ns=0), dict(last_ns=EPOCH), dict(write_ns=3*MS),
                       dict(other_sync_ns=1), dict(wal_sync_calls=0, wal_sync_ns=0),
                       dict(errors=1), dict(write_calls=-1), dict(db_sync_calls=True)):
            with self.subTest(fields=fields), self.assertRaises(backend.Failure):
                writer.storage.validate(batches, [samples[0]._replace(**fields), *samples[1:]])

    def test_probe_rejects_experimental_waits_before_collecting_evidence(self):
        # A retained suffix cannot reconstruct when steady waiting was armed.
        with TemporaryDirectory() as tmp:
            generated = writer.prepare(Path(tmp))
            entry = (generated / "Program.csxx").read_text(encoding="utf-8")
            self.assertNotIn("--steady-wait", entry)
            self.assertIn("bool steadyWait = false;", entry)
            self.assertNotIn("--burst-wait", entry)
            self.assertIn("bool burstWait = false;", entry)
            self.assertIn("args.Length == 5 && !maintenance && !steadyWait", entry)
            self.assertIn('args[4] == "--passive-checkpoint"', entry)

    def test_temporary_project_and_anchor_guard(self):
        with TemporaryDirectory() as tmp:
            work = Path(tmp)
            generated = writer.prepare(work)
            notes = (generated / "Notes.csxx").read_text(encoding="utf-8")
            self.assertIn("ready = 1 + commands.Count / 3;", notes)
            self.assertEqual(notes.count("await Task.Delay(2);"), 1)
            self.assertIn("WriterProbe.WriterObserveReceipt", notes)
            self.assertIn("WriterProbe.WriterObserveBatch", notes)
            self.assertIn("WriterProbe.WriterObserveBatch(Receipt.Publish(committed, results[0]),", notes)
            self.assertEqual(notes.count("committed = true;"), 1)
            self.assertNotIn("long committed =", notes)
            commit = notes.index('db.Execute("COMMIT");')
            timestamp = notes.index("commitEnd = Stopwatch.GetTimestamp();")
            confirmed = notes.index("committed = true;")
            reply = notes.index("replies.TryWrite(Receipt.Publish(committed, results[i]))")
            self.assertLess(commit, timestamp)
            self.assertLess(timestamp, confirmed)
            self.assertLess(confirmed, reply)
            self.assertEqual((work / "StoreApi/writer_probe.c").read_bytes(), writer.HELPER.read_bytes())
            with self.assertRaises(backend.Failure):
                writer.instrument(notes)

    def test_wait_rejection_and_cooldown(self):
        report, batches, receipts = example()
        data = writer.sidecar(report, "0" * 64, None, batches, receipts)
        a, b = data["windows"]
        self.assertEqual((a["wait_attempts"], a["timer_rejections"], a["actual_wait_ns"]), (2, 1, 4 * MS))
        self.assertEqual((a["committed_rows"], a["batch_histogram"]["2-3"]), (3, 1))
        self.assertEqual((a["commit_ns"], a["reply_span_ns"]), (6 * MS, 20))
        self.assertEqual(a["oldest_command_age_ns"], 497)
        self.assertEqual(a["gap_samples"], 2)
        self.assertEqual((b["reasons"]["timer_cooldown"], b["full_batches"]), (1, 1))
        self.assertIsNone(b["next_batch_gap_ns"])
        self.assertEqual(data["overwritten"], 0)

    def test_missing_prefix_is_not_a_zero_window(self):
        report, batches, receipts = example()
        with patch.object(writer, "CAPACITY", 2):
            data = writer.sidecar(report, "a" * 64, None, batches[-2:], receipts)
        self.assertEqual(data["overwritten"], 17)
        self.assertFalse(data["windows"][0]["coverage_complete"])
        self.assertTrue(data["windows"][1]["coverage_complete"])
        self.assertEqual(data["windows"][0]["committed_rows"], 1)

    def test_slow_serial_warmups_are_idle_before_the_measurement_epoch(self):
        report, batches, receipts = example(32)
        self.assertLess(batches[16].first_ns, 0)
        self.assertEqual(writer.check_batches(report, batches, receipts), 0)
        for reason in (0, 3):
            bad = batches.copy()
            bad[16] = bad[16]._replace(reason=reason, timer=int(reason == 0))
            with self.subTest(reason=reason), self.assertRaisesRegex(backend.Failure, "Wait decision"):
                writer.check_batches(report, bad, receipts)

    def test_policy_boundaries(self):
        _, batches, _ = example()
        batch = batches[-1]
        slow = [True] * 12 + [False] * 4
        now = batch.first_ns
        for ready, expected in ((16, 4), (12, 5), (11, 0), (1, 6)):
            self.assertEqual(writer.decision(batch._replace(ready=ready), slow, 0, now, now), expected)
        self.assertEqual(writer.decision(batch, slow, 0, 0, now + 1), 3)
        self.assertEqual(writer.decision(batch, slow[1:] + [False], 0, 0, now + 1), 2)
        self.assertEqual(writer.decision(batch, slow, 1, 0, 0), 1)

    def test_tampering(self):
        report, batches, receipts = example()
        for change in (dict(batch_id=99), dict(commit_ns=0), dict(reason=3),
                       dict(first_id=19), dict(ready=True), dict(ready=17), dict(wait_end_ns=0)):
            with self.subTest(change), self.assertRaises(backend.Failure):
                writer.check_batches(report, batches[:-1] + [batches[-1]._replace(**change)], receipts)
        for change in (dict(note_id=2), dict(entered_ns=0), dict(received_ns=500 * MS)):
            with self.subTest(change), self.assertRaises(backend.Failure):
                writer.check_receipts(report, receipts[:-1] + [receipts[-1]._replace(**change)])
        report["sqlite_trace"]["groups"]["commit"]["slowest"][-1][3] = 15
        with self.assertRaises(backend.Failure):
            writer.check_batches(report, batches, receipts)
        report["seed_ns"][0] += 3 * MS
        with self.assertRaises(backend.Failure):
            writer.check_receipts(report, receipts)

    def test_native_format_epoch_and_header(self):
        _, batches, receipts = example()
        b, r = batches[0], receipts[0]
        record = struct.pack("=22q", *b[:7], *(0 if v is None else v + EPOCH for v in b[7:]),
                             r.note_id, *(t + EPOCH for t in r[1:]))
        header = [1, fixed.NS, writer.CAPACITY, 1, 0, 1]
        raw = struct.pack("=6q", *header) + record
        self.assertEqual(writer.decode(raw, EPOCH), ([b], [r]))
        for i in range(len(header)):
            changed = header.copy()
            changed[i] += 1
            with self.subTest(field=i), self.assertRaises(backend.Failure):
                writer.decode(struct.pack("=6q", *changed) + record, EPOCH)
        for data in (b"", raw[:-1], raw + b"x"):
            with self.assertRaises(backend.Failure):
                writer.decode(data, EPOCH)


if __name__ == "__main__":
    unittest.main()
