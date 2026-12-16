"""Check BUILD's oracle and evidence handling independently of the compiler."""

from contextlib import redirect_stderr
from io import StringIO
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import fixtures
import measure


class BuildTests(unittest.TestCase):
    def test_project_sizes_and_edit_isolation(self):
        for count, total in [(1, 16), (50, 1097), (500, 123272)]:
            revisions = list(fixtures.project(count))
            self.assertEqual([n for _, _, n in revisions],
                             [total, total, total + 5, total + 10, total + 20, total + 25,
                              "CSXX2008", total + 25])
            self.assertEqual(revisions[-1][1], revisions[-3][1])
            for index, (label, files, _) in enumerate(revisions):
                self.assertEqual(sum(f.endswith(".csxx") for f in files), count)
                if index:
                    previous = revisions[index - 1][1]
                    self.assertEqual(sum(files[f] != previous[f] for f in files), int(label != "unchanged"))

    def test_same_size_same_mtime_dependencies(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for label, files, _ in fixtures.dependencies():
                measure.apply(root, files)
                stats = [(p.stat().st_mtime_ns, p.stat().st_size) for p in map(root.joinpath, files)]
                if label == "cold":
                    original = stats
                self.assertEqual(stats, original)
                self.assertEqual({name: (root / name).read_bytes().decode() for name in files}, files)

    def test_clean_run_cannot_prime_incremental_outputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp) / "App"
            binary = app / "bin/Program"
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b"cached")
            with measure.clean_outputs(app):
                self.assertFalse(binary.parent.exists())
                binary.parent.mkdir()
                binary.write_bytes(b"clean")
                (app / "obj").mkdir()
            self.assertEqual(binary.read_bytes(), b"cached")
            self.assertFalse((app / "obj").exists())

    def test_evidence_includes_diagnostics_ir_symbols_and_program_exit(self):
        symbols = json.dumps([dict(file="/source/Program.csxx", line=3)]).encode()
        clean = dict(check=(0, b"", b"ok"), symbols=(0, symbols, b""), ir=b"IR", header=b"header",
                     run=(16, b"16\n", b""))
        self.assertEqual(measure.compare(clean, dict(clean), Path("/source"))["exit_code"], 16)
        for key, stale in [("check", (0, b"", b"wrong")), ("symbols", (0, b"[]", b"")),
                           ("ir", b"old"), ("header", b"old"), ("run", (17, b"16\n", b""))]:
            with self.assertRaisesRegex(ValueError, key):
                measure.compare(clean, dict(clean, **{key: stale}), Path("/source"))

    def test_global_symbols_ignore_addresses_and_order(self):
        with patch("measure.subprocess.check_output") as nm:
            nm.return_value = b"_main T 1000 8\n_puts U 0 0\n"
            first = measure.native_symbols("app")
            nm.return_value = b"_puts U\n_main T 2000 8\n"
            self.assertEqual(first, measure.native_symbols("app"))
            nm.return_value = b"_puts U\n"
            with self.assertRaises(ValueError):
                measure.native_symbols("app")

    def test_trace_summary_keeps_diagnostics_and_rejects_missing_hits(self):
        trace = b'csxx-trace {"stage":"parse","status":"hit","us":5}\n'
        diagnostic = b"Program.csxx:2:13: error CSXX2008\r\n"
        bodies = b'csxx-trace {"stage":"bodies","status":"partial","reused":3,"total":4,"us":9}\n'
        text, stages = measure.split_trace(trace + diagnostic + trace + bodies)
        self.assertEqual(text, diagnostic)
        self.assertEqual(stages["parse"]["hit"], {"calls": 2, "us": 10})
        self.assertEqual(stages["bodies"]["partial"]["reused"], 3)
        samples = dict(clean=dict(stages={}), cached=dict(stages=dict(check=stages, build=stages)))
        measure.check_trace("private", samples, 3, True)
        with self.assertRaisesRegex(ValueError, "unchanged files"):
            measure.check_trace("private", samples, 4, True)
        with self.assertRaisesRegex(ValueError, "frontend"):
            measure.check_trace("unchanged", samples, 3, True)
        with patch("measure.platform.system", return_value="Linux"):
            stages["frontend"] = {"hit": {}}
            with self.assertRaisesRegex(ValueError, "object"):
                measure.check_trace("unchanged", samples, 3, True)
        samples["clean"]["stages"]["build"] = stages
        with self.assertRaisesRegex(ValueError, "CSXX_NO_CACHE"):
            measure.check_trace("cold", samples, 3, True)

    def test_reductions_require_six_pairs(self):
        row = {variant: {"elapsed_ns": dict.fromkeys(measure.COMMANDS, ns)}
               for variant, ns in [("clean", 8_000_000), ("cached", 2_000_000)]}
        self.assertEqual(measure.summarize([row])["paired_elapsed_reduction"], {})
        report = measure.summarize([row] * 6)
        self.assertEqual(report["median_ms"]["build"], {"clean": 8, "cached": 2})
        self.assertEqual(report["paired_elapsed_reduction"]["build"]["median"], 0.75)

    def test_reject_invalid_counts_and_existing_outputs(self):
        with tempfile.TemporaryDirectory() as root, redirect_stderr(StringIO()):
            out = Path(root) / "data.json"
            args = ["--output", str(out)]
            for count in ("0", "101"):
                with self.assertRaises(SystemExit):
                    measure.arguments(args + ["--rounds", count])
            out.touch()
            with self.assertRaises(SystemExit):
                measure.arguments(args)


if __name__ == "__main__":
    unittest.main()
