"""Check the frozen harness and paired layout without executing a compiler."""

from hashlib import sha256
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import stage


class StagingTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.sdk = self.root / "local sdk"
        self.compiler = self.sdk / stage.COMPILER
        self.compiler.parent.mkdir(parents=True)
        self.compiler.write_bytes(b"fixture only")
        self.compiler.chmod(0o755)
        self.out = self.root / "new trial"

    def test_frozen_pair(self):
        digest = stage.stage(self.sdk, self.out)
        self.assertEqual((self.out / "sdk" / stage.COMPILER).read_bytes(), b"fixture only")
        self.assertTrue(os.access(self.out / "sdk" / stage.COMPILER, os.X_OK))
        for folder in ("temp", "data"):
            self.assertEqual(list((self.out / folder).iterdir()), [])
        self.assertEqual(sha256((self.out / "trial.py").read_bytes()).hexdigest(),
                         "d758adacdf724e5f5a21ec8db23a967ddee4ef97292eb5a661a08c845e4c6228")
        before = self.out / "control"
        after = self.out / "src"
        for arm in (before, after):
            self.assertEqual({p.relative_to(arm).as_posix() for p in arm.rglob("*") if p.is_file()},
                             set(stage.INPUTS))
        for name in stage.INPUTS:
            self.assertEqual((before / name).read_bytes(), (stage.ROOT / name).read_bytes())
        # Use the measured harness itself to verify both arms and import roots.
        check = "import trial; trial.environment(); trial.fingerprints()"
        subprocess.run([sys.executable, "-B", "-c", check], cwd=self.out, check=True)
        with patch.object(stage, "ROOT", before):
            self.assertEqual(stage.stage(self.sdk, self.root / "repeat"), digest)

    def test_refuses_missing_sdk_and_unsafe_destinations(self):
        with self.assertRaises(ValueError):
            stage.stage(self.sdk, self.sdk / "nested")
        self.out.mkdir()
        marker = self.out / "trial.py"
        marker.write_bytes(b"existing")
        with self.assertRaises(FileExistsError):
            stage.stage(self.sdk, self.out)
        self.assertEqual(marker.read_bytes(), b"existing")
        self.compiler.unlink()
        with self.assertRaises(ValueError):
            stage.stage(self.sdk, self.root / "missing")

    def test_refuses_changed_harness_or_ambiguous_source(self):
        (self.root / "trial.py").write_bytes(b"changed")
        with patch.object(stage, "HERE", self.root), self.assertRaisesRegex(ValueError, "Frozen"):
            stage.stage(self.sdk, self.out)
        program = self.root / stage.PROGRAM
        program.parent.mkdir(parents=True)
        for count in (0, 2):
            program.write_bytes(stage.ARGUMENT * count)
            with (patch.object(stage, "ROOT", self.root), patch.object(stage, "INPUTS", [stage.PROGRAM]),
                  self.assertRaisesRegex(ValueError, "exactly one")):
                stage.stage(self.sdk, self.out)
        self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
