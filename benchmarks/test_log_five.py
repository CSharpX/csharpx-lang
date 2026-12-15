"""Check balance, the input oracle and failure handling without installing the compilers."""

from collections import Counter
import os
from pathlib import Path
import shutil
import tempfile
import unittest

import log_ab
import log_five
import workload


class TestFive(unittest.TestCase):
    def test_balanced_pairs(self):
        names = ["CSharpX", "Rust", "NativeAOT", "Go", "C++"]
        runs = list(log_five.orders(names, 3, 42))
        self.assertEqual(len(runs), 30)
        self.assertEqual(runs, list(log_five.orders(names, 3, 42)))
        self.assertNotEqual(runs, list(log_five.orders(names, 3, 43)))
        for i in range(0, 30, 2):
            self.assertEqual(runs[i], runs[i + 1][::-1])
        for group in range(0, 30, 10):
            for column in zip(*runs[group:group + 10]):
                self.assertEqual(Counter(column), Counter({name: 2 for name in names}))

    def test_fixture(self):
        with tempfile.TemporaryDirectory() as work:
            info, _ = workload.generate(Path(work) / "input", 2048)
            self.assertEqual((info["sha256"], info["sorted_output_sha256"]), log_ab.FIXTURES[2048])

    def test_invalid_output_cannot_produce_a_summary(self):
        with tempfile.TemporaryDirectory() as work:
            data = Path(work) / "input"
            data.write_bytes(b"unexpected output\n")
            result = dict(status="failed", warmups=1, rounds=10, order_seed=3, samples=[])
            # true passes --empty but omits the required output on its second invocation.
            with self.assertRaises(ValueError):
                log_five.measure(result, {"missing": Path(shutil.which("true"))}, data, [b"x\n"], os.environ)
            self.assertEqual(result["status"], "failed")
            self.assertNotIn("summary", result)
            self.assertEqual([s["verified"] for s in result["samples"]], [True, False])
            self.assertIn("user_cpu_s", result["samples"][0])
            self.assertIn("system_cpu_s", result["samples"][0])

    def test_exit_status_and_extra_output(self):
        with tempfile.TemporaryDirectory() as work:
            data = Path(work) / "input"
            data.write_bytes(b"x\ny\n")
            with self.assertRaises(RuntimeError):
                workload.sample(Path(shutil.which("false")), "workload", data, [], os.environ)
            with self.assertRaises(ValueError):
                workload.sample(Path(shutil.which("cat")), "workload", data, [b"x\n"], os.environ)


if __name__ == "__main__":
    unittest.main()
