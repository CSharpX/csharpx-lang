"""Check the array pipeline oracle and controls without requiring native builds."""

from contextlib import redirect_stderr
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import linq_pipeline as bench


class PipelineTests(unittest.TestCase):
    def test_smoke_cases(self):
        examples = {"empty": (0, "0 0"), "none": (0, "-2086501 0"), "all": (257, "2119654 197656"),
                    "sparse": (3, "-2066205 1332"), "mixed": (130, "6902 97716")}
        self.assertEqual(set(bench.PATTERNS), set(examples))
        for case, (count, result) in examples.items():
            data = bench.reference(case, 257, 3)
            self.assertEqual((data["accepted_per_pass"], data["expected"]), (count, result + "\n"))

    def test_a_single_survivor_changes_on_every_pass(self):
        # Initial value 18. The three projections after mutation are 38, 40, 42.
        data = bench.reference("all", 1, 3)
        self.assertEqual(data["expected"], "18 244\n")
        self.assertEqual(bench.reference("none", 1, 3)["expected"], "-17 0\n")

    def test_rounds_reverse_then_rotate(self):
        for size in (3, 4):
            items = list(range(size))
            for i in range(0, size * 2, 2):
                self.assertEqual(bench.order(items, i)[::-1], bench.order(items, i + 1))
            for j in range(size):
                self.assertCountEqual((bench.order(items, i)[j] for i in range(size * 2)), items * 2)

    def test_ir_counts_static_calls_and_exact_marker(self):
        with TemporaryDirectory() as root:
            path = Path(root) / "kernel.ll"
            path.write_text(f"""{bench.MARKER}
{bench.MARKER}.other
declare ptr @csxx_object(i64, ptr, i64)
define internal i32 @total(i1 %p) {{
  %v = tail call ptr @csxx_object(i64 8, ptr null, i64 1)
  br i1 %p, label %yes, label %no
}}
""")
            ir = bench.summarize_ir(path)
            self.assertEqual([ir[k] for k in ("markers", "functions", "branches", "object_calls", "array_calls")],
                             [1, 1, 1, 1, 0])

    def test_reject_bad_parameters_and_existing_outputs(self):
        with TemporaryDirectory() as root, redirect_stderr(StringIO()), patch.object(bench.platform, "system",
                                                                                   return_value="Linux"):
            output = Path(root) / "out"
            args = ["--output", str(output)]
            for option in (["--passes", "0"], ["--passes", "129"], ["--length", "1000001"],
                           ["--warmups", "-1"], ["--rounds", "0"], ["--ir-dir", root]):
                with self.assertRaises(SystemExit):
                    bench.arguments(args + option)
            output.touch()
            with self.assertRaises(SystemExit):
                bench.arguments(args)


if __name__ == "__main__":
    unittest.main()
