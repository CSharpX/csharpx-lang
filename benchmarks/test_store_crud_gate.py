"""Offline regression checks for the paired StoreApi read and write gate."""

from contextlib import redirect_stderr, redirect_stdout
import hashlib
from io import StringIO
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import store_compare as compare
import store_crud_gate as gate
from test_store_compare import sql


def trial(clients, records, epoch, duration):
    """Equal-time clients, one transaction per write and retained calls in warmup."""
    total = records + 2 * clients

    def group(calls, offset, commit=False):
        first = epoch + offset
        slowest = []
        for i in range(min(calls, 32)):
            start = first + 10 * i
            slowest.append([start, 1, start - 2, 1] if commit else [start, 1])
        return dict(calls=calls, first_ns=first if calls else 0, over_100ms=0,
                    total_ns=calls, slowest=slowest)

    groups = dict(begin=group(3 * total, 1), write=group(3 * total, 2),
                  commit=group(3 * total, 3, True), read=group(total, 4),
                  other=group(1, 0), control=group(0, 0))
    count = records // clients
    offsets = {verb: [(4 * j + i) * duration for j in range(count)] * clients
               for i, verb in enumerate(compare.VERBS)}
    raw = dict(warmup_ns=[epoch, epoch + 1000], start_ns=epoch + 2000,
               sql=dict(schema=1, groups=groups), offsets_ns=offsets)
    return compare.sample({verb: [duration] * records for verb in compare.VERBS},
                          count * 4 * duration, clients, records, raw)


def fixture(clients, candidate_ns):
    slots, records = {8: (32, 1024), 32: (64, 3072)}[clients]
    settings = compare.settings(clients, 4, slots, records, 12, 2, sqlite_tail=True)
    sources = {name: compare.digest(path) for name, path in compare.files(compare.ROOT).items()}
    total = records + 2 * clients
    variants = {name: dict(sources_sha256=sources, binary_sha256=f"{clients + i:064x}",
                           samples=[], sqlite_profiles=[sql(total, total * 3) for _ in range(2)])
                for i, name in enumerate(compare.VARIANTS)}
    order = compare.alternating(12)
    epoch = clients * 10**9
    for pair in order:
        for name in pair:
            duration = 1_000_000 if name == "baseline" else candidate_ns
            variants[name]["samples"].append(trial(clients, records, epoch, duration))
            epoch += 10**9
    return dict(**settings, order=order, sqlite_order=compare.alternating(2), variants=variants,
                platform="fixture", python="3.12", compiler="csxx",
                compiler_sha256=compare.digest(Path(__file__)), database_location=dict(custom=True, drive="D:"),
                **compare.summarize(variants, 2 * clients, records))


class CrudGate(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.out = Path(tmp.name) / "verdict.json"
        self.paths = [Path(tmp.name) / f"paired-{n}.json" for n in (8, 32)]

    def invoke(self, *flags, baseline=compare.ROOT):
        argv = ["store_crud_gate.py", "--baseline", str(baseline), "--compiler", __file__, *flags,
                "--verdict", str(self.out), *map(str, self.paths)]
        with patch.object(sys, "argv", argv), redirect_stdout(StringIO()), redirect_stderr(StringIO()):
            gate.main()

    def test_exact_inclusive_limit(self):
        self.assertTrue(gate.guard(0.000100, 0.000110)["passed"])
        self.assertFalse(gate.guard(10.0, 11.000001)["passed"])
        for value in (None, False, 0.0, -1.0, float("nan"), float("inf")):
            with self.subTest(value=value), self.assertRaises(ValueError):
                gate.guard(value, 0.5)

    def test_complete_replay_keeps_failed_verdict_and_rejects_overwrite(self):
        for path, clients, ns in zip(self.paths, (8, 32), (1_100_000, 1_100_001)):
            path.write_text(json.dumps(fixture(clients, ns)), encoding="utf-8")
        with self.assertRaises(SystemExit) as result:
            self.invoke()
        self.assertEqual(result.exception.code, 1)
        raw = self.out.read_bytes()
        data = json.loads(raw)
        self.assertFalse(data["passed"])
        self.assertEqual(len(data["reports"]), 2)
        for index, row in enumerate(data["reports"]):
            self.assertEqual(row["report_sha256"], hashlib.sha256(self.paths[index].read_bytes()).hexdigest())
            self.assertEqual([m["passed"] for m in row["metrics"]], [index == 0] * 4)
        with self.assertRaises(SystemExit) as result:
            self.invoke()
        self.assertEqual(result.exception.code, 2)
        self.assertEqual(self.out.read_bytes(), raw)

    def test_get_tail_cannot_hide_behind_faster_writes(self):
        def arm(read, write):
            def stats(value):
                return dict(requests=1000, p99_ms=1.0, p999_ms=value)
            return dict(pooled=dict(methods={"GET": stats(read)}, writes=stats(write)))
        report = dict(variants=dict(baseline=arm(2.0, 2.0), candidate=arm(2.3, 1.0)))
        failures = [(m["group"], m["metric"]) for m in gate.metrics(report) if not m["passed"]]
        self.assertEqual(failures, [("GET", "p999_ms")])

    def test_windows_gate_requires_a_selected_drive_and_distinct_sources(self):
        baseline = self.out.parent / "baseline"
        for name, path in compare.files(compare.ROOT).items():
            copy = baseline / "examples" / name
            copy.parent.mkdir(parents=True, exist_ok=True)
            copy.write_bytes(path.read_bytes() + (b"\n" if name == "StoreApi/Notes.csxx" else b""))
        sources = {k: compare.digest(p) for k, p in compare.files(baseline).items()}
        for path, clients in zip(self.paths, (8, 32)):
            report = fixture(clients, 1_000_000)
            report["platform"] = "Windows-test"
            if clients == 8:
                gate.verify(report, clients, compare.ROOT, None, None)  # General replay allows A/A.
                with self.assertRaisesRegex(ValueError, "distinct StoreApi"):
                    gate.verify(report, clients, compare.ROOT, None, None, windows_volume=True)
            report["variants"]["baseline"]["sources_sha256"] = sources
            path.write_text(json.dumps(report), encoding="utf-8")
        for change in (dict(platform="Linux"), dict(database_location=dict(custom=False, drive="D:")),
                       dict(database_location=dict(custom=True, drive=""))):
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "Windows volume"):
                gate.verify({**report, **change}, clients, baseline, None, None, windows_volume=True)
        self.invoke("--windows-volume", baseline=baseline)
        verdict = json.loads(self.out.read_bytes())
        self.assertTrue(verdict["windows_volume_required"] and verdict["passed"])

    def test_boolean_sql_schema_is_not_version_one(self):
        report = fixture(8, 1_000_000)
        sample = report["variants"]["candidate"]["samples"][0]
        sample["sqlite_tail"]["raw"]["sql"]["schema"] = True
        with self.assertRaisesRegex(ValueError, "integer SQLite trace schema"):
            gate.verify(report, 8, compare.ROOT, None, None)

    def test_protocol_rejects_omitted_duplicate_and_changed_data(self):
        for body in ('{"clients":8,"clients":32}', '{}', '{"error":"database"}'):
            self.paths[0].write_text(body, encoding="utf-8")
            with self.assertRaises(SystemExit) as result:
                self.invoke()
            self.assertEqual(result.exception.code, 2)
            self.assertFalse(self.out.exists())
        report = fixture(8, 1_000_000)
        for field, bad in (("clients", 32), ("records", 512), ("rounds", 2),
                           ("workers", 1), ("candidate_passive_checkpoint", True),
                           ("sqlite_tail", False), ("sqlite_samples", 0), ("verified", False)):
            with self.subTest(field=field), self.assertRaises(ValueError):
                gate.verify({**report, field: bad}, 8, compare.ROOT, None, None)
        report["variants"]["candidate"]["pooled"]["methods"]["GET"]["p999_ms"] += 1
        with self.assertRaisesRegex(ValueError, "Statistics"):
            gate.verify(report, 8, compare.ROOT, None, None)

    def test_repeated_sample_rejected_even_when_statistics_match(self):
        report = fixture(8, 1_000_000)
        samples = report["variants"]["baseline"]["samples"]
        samples[1] = samples[0]
        with self.assertRaisesRegex(ValueError, "out-of-order"):
            gate.verify(report, 8, compare.ROOT, None, None)

    def test_mixed_identity_and_overlapping_clock_ranges(self):
        # Isolate cross-report checks from the full raw-data verification above.
        base = dict(platform="windows", compiler="csxx", compiler_sha256="a" * 64, python="3.12",
                    database_location=dict(custom=True, drive="D:"), variants={})
        self.paths[0].write_text(json.dumps(base), encoding="utf-8")
        with patch.object(gate, "metrics", return_value=[dict(passed=True)]):
            for change in (dict(compiler_sha256="b" * 64), dict(python="3.11"), dict(platform="other"),
                           dict(database_location=dict(custom=True, drive="C:"))):
                self.paths[1].write_text(json.dumps({**base, **change}), encoding="utf-8")
                with patch.object(gate, "verify", side_effect=[(10, 20), (30, 40)]):
                    with self.assertRaisesRegex(ValueError, "Inconsistent"):
                        gate.evaluate(self.paths, compare.ROOT)
            self.paths[1].write_text(json.dumps(base), encoding="utf-8")
            with patch.object(gate, "verify", side_effect=[(10, 20), (15, 25)]):
                with self.assertRaisesRegex(ValueError, "Overlapping"):
                    gate.evaluate(self.paths, compare.ROOT)
            with patch.object(gate, "verify", side_effect=[(30, 40), (10, 20)]):
                self.assertTrue(gate.evaluate(self.paths, compare.ROOT)["passed"])


if __name__ == "__main__":
    unittest.main()
