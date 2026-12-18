"""Exercise clock boundaries and conservative attribution without timing real I/O."""

from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from store_volume_overlap import flush, overlap, writer

MS = 1_000_000
EPOCH = 11_000 * MS


def sample(first, last, wal):
    return writer.storage.Sample(first * MS, last * MS, 2, wal * MS, 0, 0, 0, 0, 1, 0, 0)


def replay(samples, slots):
    return overlap(samples, EPOCH, 500 * MS, EPOCH - MS,
                   [(EPOCH + a * MS, EPOCH + b * MS) for a, b in slots])


class VolumeOverlap(unittest.TestCase):
    def test_multiple_calls_and_disjoint_intervals(self):
        # Only 20 ms of the envelope can fall outside WAL synchronization.
        # Either intersection might lose the full 20 ms, but their union cannot.
        stats = replay([sample(10, 300, 270)], [(0, 110), (150, 270), (499, 510)])
        batch, = stats["batches"]
        self.assertEqual(batch["minimum_overlap_ns"], 200 * MS)
        self.assertEqual([f["minimum_overlap_ns"] for f in batch["flushes"]], [80 * MS, 100 * MS])
        self.assertEqual(stats["slow_flushes"], 2)
        self.assertEqual(stats["unmatched_slow_flushes"], [])

    def test_warmup_threshold_touch_and_ambiguous_overlap(self):
        stats = replay([sample(-200, -1, 170), sample(0, 110, 100), sample(120, 380, 110)],
                       [(0, 120), (130, 255), (380, 500)])
        self.assertEqual(stats["slow_wal_batches"], 1)
        batch, = stats["batches"]
        self.assertEqual(batch["batch"], 3)
        self.assertEqual(batch["minimum_overlap_ns"], 0)
        self.assertEqual(len(batch["flushes"]), 1)
        self.assertEqual(stats["unmatched_slow_flushes"], [0, 1, 2])

    def test_reject_uncovered_epochs(self):
        for due, last in [(1, 501), (-1, 499)]:
            with self.assertRaisesRegex(ValueError, "cover"):
                overlap([], EPOCH, 500 * MS, EPOCH + due * MS, [(EPOCH + MS, EPOCH + last * MS)])

    def test_replay_preserves_absolute_clock_and_refuses_buffered_or_reordered_rows(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "probe.csv"
            rows = [",".join(flush.HEADER)]
            for i in range(10):
                t = EPOCH + 100 * MS * i
                rows.append(f"durable,10,1,{i},{t},{t},{t+1},{t+4}")
            text = "\n".join(rows)
            path.write_bytes(text.encode("utf-16"))
            stats, epoch, intervals = flush.read_trace(path, mode="durable")
            self.assertEqual((epoch, intervals[0]), (EPOCH, (EPOCH + 1, EPOCH + 4)))
            self.assertEqual(stats, flush.verify(path))
            for bad in [text.replace("durable", "buffered"), text.replace(",1,9,", ",1,8,")]:
                path.write_bytes(bad.encode())
                with self.assertRaises(ValueError):
                    flush.read_trace(path, mode="durable")


if __name__ == "__main__":
    unittest.main()
