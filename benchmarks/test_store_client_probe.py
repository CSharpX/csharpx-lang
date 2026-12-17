"""Client sidecar timing, replay, overload and loopback rotation checks."""

from contextlib import nullcontext, redirect_stderr, redirect_stdout
from copy import deepcopy
from io import StringIO
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import store_client_probe as probe
from store_client_probe import Event, NS, Row, backend, fixed


def sample():
    rows = [Row(0, 2, 4, 10, 0, "ok", 2), Row(NS // 2, NS // 2, NS, NS + 10, 0, "ok", 3)]
    report = dict(schema=1, settings=dict(clients=1), rows=rows, columns=list(Row._fields),
                  seed_ns=[10, 20], epoch_ns=100, runner_sha256=fixed.digest(Path(fixed.__file__)))
    record = probe.Capture()
    record.epoch = 100
    record.warmups = [[10, 20, 30]]
    record.events = [Event(0, 3, 12, 83, None, None), Event(0, NS - 1, NS + 14, NS - 11, None, None)]
    return report, record


def invoke(*args):
    with patch.object(sys, "argv", ["store_client_probe.py", *map(str, args)]), \
            redirect_stdout(StringIO()), redirect_stderr(StringIO()):
        probe.main()


class ClientProbe(unittest.TestCase):
    def test_timed_gaps_exclude_warmup_and_preserve_drops(self):
        report, record = sample()
        report["rows"].insert(1, Row(5, 6))
        record.events.insert(1, None)
        summary = probe.diagnostics(report, record.warmups, record.events)["summary"]
        self.assertEqual(summary["previous_end_gap"]["requests"], 1)
        self.assertEqual(summary["previous_end_gap"]["max_ms"], (NS - 11) / 1e6)
        self.assertEqual(summary["previous_validation_gap"]["max_ms"], (NS - 13) / 1e6)
        self.assertEqual(summary["validation"]["max_ms"], 4 / 1e6)
        self.assertEqual(summary["clients"], [dict(requests=2, reconnects=0)])
        self.assertIsNone(summary["reconnect"])
        record.events[1] = record.events[0]
        with self.assertRaisesRegex(backend.Failure, "Dropped"):
            probe.diagnostics(report, record.warmups, record.events)

    def test_bad_dequeue_validation_gap_client_and_reconnect(self):
        report, record = sample()
        first, second = record.events
        for bad in (None, first._replace(client=1), first._replace(dequeue_ns=True),
                    first._replace(dequeue_ns=1, previous_end_gap_ns=81),
                    first._replace(dequeue_ns=5, previous_end_gap_ns=85),
                    first._replace(validated_ns=9), first._replace(validated_ns=NS),
                    first._replace(previous_end_gap_ns=1), first._replace(reconnect_end_ns=10),
                    first._replace(reconnect_start_ns=4, reconnect_end_ns=6)):
            with self.subTest(bad=bad), self.assertRaises(backend.Failure):
                probe.diagnostics(report, record.warmups, [bad, second])
        with self.assertRaises(backend.Failure):
            probe.diagnostics(report, record.warmups, [first])
        for wrong in ([[10, 20, 101]], [[10, 20, 19]], [[11, 20, 30]]):
            with self.assertRaises(backend.Failure):
                probe.diagnostics(report, wrong, record.events)

    def test_idle_reconnect_is_required_and_must_fit_http_interval(self):
        report, record = sample()
        t = 11 * NS
        report["rows"][1] = Row(NS // 2, NS // 2, t, t + 10, 0, "ok", 3)
        reconnect = Event(0, t - 2, t + 15, t - 12, t + 1, t + 8)
        record.events[1] = reconnect
        summary = probe.diagnostics(report, record.warmups, record.events)["summary"]
        self.assertEqual(summary["reconnect"]["max_ms"], 7 / 1e6)
        self.assertEqual(summary["clients"][0]["reconnects"], 1)
        for start, end in ((None, None), (t - 1, t), (t + 2, t + 1), (t, t + 11)):
            record.events[1] = reconnect._replace(reconnect_start_ns=start, reconnect_end_ns=end)
            with self.assertRaises(backend.Failure):
                probe.diagnostics(report, record.warmups, record.events)

    def test_verify_hash_identity_clock_quantiles_and_exclusive_creation(self):
        report, record = sample()
        with TemporaryDirectory() as folder:
            raw, trace = Path(folder, "raw.json"), Path(folder, "trace.json")
            probe.write(raw, report)
            summary = probe.save(record, raw, trace)
            self.assertEqual(probe.verify(raw, trace), summary)
            data = json.loads(trace.read_bytes())
            self.assertEqual(data["report_sha256"], fixed.digest(raw))
            with self.assertRaises(FileExistsError):
                probe.save(record, raw, trace)
            for key, value in (("frequency_hz", 1), ("epoch_ns", 101), ("seed_ns", [11, 20]),
                               ("run_id", "a"), ("columns", []), ("probe_sha256", "bad"), ("summary", {})):
                trace.write_text(json.dumps({**data, key: value}))
                with self.assertRaises(backend.Failure):
                    probe.verify(raw, trace)
            trace.write_text(json.dumps(data))
            raw.write_bytes(raw.read_bytes() + b" ")
            with self.assertRaises(backend.Failure):
                probe.verify(raw, trace)

    def test_native_forwarding_keeps_sidecar_on_timing_gate_failure(self):
        report, record = sample()
        with TemporaryDirectory() as folder:
            raw, trace = Path(folder, "raw.json"), Path(folder, "trace.json")

            def fail_after_write():
                self.assertEqual(sys.argv[1:], ["--output", str(raw), "--sqlite-tail", "--max-p99-ms", "1"])
                probe.write(raw, report)
                raise SystemExit(2)

            with patch.object(probe, "capture", return_value=nullcontext(record)), \
                    patch.object(fixed, "main", fail_after_write), self.assertRaises(SystemExit):
                invoke("--sqlite-tail", "--client-sidecar", trace, "--output", raw, "--max-p99-ms", 1)
            self.assertEqual(probe.verify(raw, trace)["reconnects"], 0)
            for output in (trace, Path(folder, "unused.json")):
                with self.assertRaises(SystemExit):
                    invoke("--client-sidecar", trace, "--output", output)

    def test_capture_restores_driver_after_failure(self):
        before = fixed.schedule, fixed.Queue, backend.Session
        with self.assertRaises(RuntimeError), probe.capture():
            self.assertIsNot(fixed.Queue, before[1])
            raise RuntimeError()
        self.assertEqual(before, (fixed.schedule, fixed.Queue, backend.Session))

    def test_loopback_startup_is_independent_of_reverse_dns(self):
        with patch("socket.getfqdn", side_effect=AssertionError("unexpected DNS lookup")):
            with probe.Fixture(("127.0.0.1", 0), probe.Success) as server:
                self.assertEqual(server.server_name, "127.0.0.1")
                self.assertGreater(server.server_port, 0)
                self.assertEqual(server.server_port, server.socket.getsockname()[1])

    def test_calibration_is_separate_and_records_real_socket_rotation(self):
        with TemporaryDirectory() as folder:
            path = Path(folder, "calibration.json")
            with self.assertRaises(SystemExit):
                invoke("--calibrate", "--output", path, "--sqlite-tail")
            self.assertFalse(path.exists())
            invoke("--calibrate", "--output", path, "--clients", 1, "--rate", 1000,
                   "--seconds", 1, "--backlog", 1000)
            invoke("--calibrate", "--verify", path, "--clients", 1)
            with self.assertRaises(SystemExit):
                invoke("--calibrate", "--verify", path, "--rate", 1001)
            data = json.loads(path.read_bytes())
            self.assertNotEqual(data["schema"], 1)
            self.assertNotIn("verified", data)
            self.assertEqual(data["summary"]["completed"], 1000)
            self.assertEqual(data["client_probe"]["summary"]["reconnects"], 1)
            self.assertIsNotNone(data["client_probe"]["events"][999][4])
            for key, value in (("mode", "native"), ("schema", 1), ("verified", True),
                               ("input_sha256", ""), ("summary", {})):
                with self.assertRaises(backend.Failure):
                    probe.verify_calibration({**data, key: value})
            missing = deepcopy(data)
            missing["client_probe"]["events"][999][4:] = [None, None]
            with self.assertRaisesRegex(backend.Failure, "Missing reconnect"):
                probe.verify_calibration(missing)


if __name__ == "__main__":
    unittest.main()
