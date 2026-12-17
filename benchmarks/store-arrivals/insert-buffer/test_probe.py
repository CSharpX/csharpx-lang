"""Staging checks and an opt-in native negative control for experiment M."""

import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest

import probe


class ProbeTests(unittest.TestCase):
    def setUp(self):
        probe.TARGET.mkdir(exist_ok=True)
        temp = TemporaryDirectory(dir=probe.TARGET)
        self.addCleanup(temp.cleanup)
        self.output = Path(temp.name) / "pair"

    def test_only_insert_arguments_change_in_measured_writer(self):
        probe.stage(self.output)
        left, right = self.output / "A", self.output / "M"
        self.assertEqual((left / "Notes.csxx").read_bytes(), probe.NOTES.read_bytes())
        for name in ("Program.csxx", "RouteResult.csxx", "Writer.csxxproj"):
            self.assertEqual((left / name).read_bytes(), (right / name).read_bytes())
        original = probe.NOTES.read_text(encoding="utf-8")
        variant = (right / "Notes.csxx").read_text(encoding="utf-8")
        self.assertEqual(variant, probe.reuse(original))
        self.assertEqual(variant.count("var insert = new string[1];"), 1)
        self.assertEqual(variant.count("finally { insert[0] = null; }"), 1)
        self.assertNotIn("retained INSERT parameter", variant)
        with self.assertRaises(FileExistsError):
            probe.stage(self.output)
        with self.assertRaises(ValueError):
            probe.reuse(variant)
        with self.assertRaises(ValueError):
            probe.reuse(original + original)

    def test_unexpected_heap_invalidates_measurement(self):
        heaps = [{"heap_id": i, "type": "heap"} for i in range(3)]
        with self.assertRaisesRegex(ValueError, "one writer"):
            probe.writer_counts({"schema": 1, "events": heaps})

    @unittest.skipUnless(os.environ.get("CSXX_TEST_COMPILER"), "Set CSXX_TEST_COMPILER for native checks")
    def test_guard_detects_retention_on_statement_failure(self):
        probe.stage(self.output)
        folder = self.output / "guard"
        source = folder / "Notes.csxx"
        # Deliberately retain only the text rejected by the FAIL trigger.
        broken = probe.substitute(source.read_text(encoding="utf-8"),
                                  "finally { insert[0] = null; }",
                                  'finally { if (text != "error") insert[0] = null; }')
        source.write_text(broken, encoding="utf-8")
        env = probe.environment(self.output)
        compiler = Path(os.environ["CSXX_TEST_COMPILER"]).resolve(strict=True)
        binary = probe.build(compiler, folder, env)
        for stress in ("0", "1"):
            work = folder / stress
            work.mkdir()
            result = subprocess.run([binary], cwd=work, env=dict(env, CSXX_GC_STRESS=stress),
                                    capture_output=True, timeout=120)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"retained INSERT parameter", result.stderr)


if __name__ == "__main__":
    unittest.main()
