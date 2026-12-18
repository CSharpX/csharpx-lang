"""Collect a hosted control, paired CRUD and VFS traces. No release decision."""

import argparse
import json
from pathlib import Path
import subprocess
import sys

from run import PLAN, prepare
from stage import ROOT


def collect(work, compiler, smoke):
    a, c = prepare(work, rate_window=True)
    shared = ["--compiler", compiler, "--database-dir", work / "data"]

    def measure(root, script, path, *args):
        command = [sys.executable, "-B", root / "benchmarks" / script, *shared, *map(str, args)]
        print(path.relative_to(work), flush=True)
        for action in ("--output", "--verify"):
            subprocess.run([*command, action, path], cwd=root, check=True)

    # Measure ordinary run-to-run variation with the same source in both
    # arms. Keep all decisions separate, even when the control itself fails.
    for label, candidate, order in (("AA", a, (8, 32)), ("AC", c, (32, 8)), ("AC2", c, (8, 32))):
        if smoke and label == "AC2":
            continue
        for clients in order:
            slots, records = PLAN[clients]
            measure(candidate, "store_compare.py", work / f"{label}-{clients}.json",
                    "--baseline", a, "--clients", clients, "--slots", slots, "--workers", 4,
                    "--records", 64 if smoke else records, "--rounds", 2 if smoke else 12,
                    "--sqlite-samples", 2, "--sqlite-tail")
        if smoke:
            continue
        reports = [work / f"{label}-{n}.json" for n in (8, 32)]
        args = [sys.executable, "-B", candidate / "benchmarks/store_crud_gate.py", *shared,
                "--baseline", a, "--verdict", work / f"{label}-verdict.json", *reports]
        status = subprocess.call(args)
        verdict = json.loads((work / f"{label}-verdict.json").read_bytes())
        if status != (0 if verdict["passed"] else 1):
            raise ValueError(f"Invalid decision for {label}")
        if status:
            print(f"::warning::{label} exceeded the 10% hosted CRUD diagnostic budget")
        subprocess.run([sys.executable, "-B", candidate / "benchmarks/store_commit_overlap.py",
                        "--compiler", compiler, "--baseline", a, "--output", work / f"{label}-overlap.json",
                        *reports], check=True)

    # Keep storage instrumentation out of the timed CRUD comparisons.
    for index, root in enumerate((a, c) if smoke else (a, c, c, a), 1):
        measure(ROOT, "store_sync_counts.py", work / f"sync-{index}-{root.name}.json",
                "--project", root / "examples/StoreApi", "--seconds", 1 if smoke else 30, "--rate", 1000)
    print("Diagnostics only. Physical-volume acceptance requires the two-period protocol.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path, help="Fresh workspace on a test volume")
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args()
    collect(args.work.resolve(), args.compiler.resolve(strict=True), args.smoke)
