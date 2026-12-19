"""Freeze two StoreApi trees that differ only in the default burst-wait flag."""

import argparse
import hashlib
from pathlib import Path


ROOT = Path(__file__).resolve().parents[3]
PROGRAM = "examples/StoreApi/Program.csxx"
SWITCH = b'bool burstWait = args.Length == 5 && args[4] == "--burst-wait";'
ENABLED = b'bool burstWait = args.Length < 5 || (args.Length == 5 && args[4] == "--burst-wait");'
SCRIPTS = (
    "benchmarks/store_arrivals.py", "benchmarks/store_compare.py", "benchmarks/store_api.py",
    "benchmarks/store_crud_gate.py", "benchmarks/store_paired_arrivals.py", "benchmarks/backend_soak.py",
    "benchmarks/analyze_store_tail.py", "benchmarks/store_commit_overlap.py", "benchmarks/test_store_recovery.py",
    "benchmarks/store_sync_counts.py", "benchmarks/store_sync.py", "benchmarks/store_sync_probe.c",
    "benchmarks/store_writer_probe.py", "benchmarks/store_writer_probe.c",
    "benchmarks/store-arrivals/burst-window/probe.py",
    "tools/verify_store_api.py", "tools/verify_soak.py",
)


def stage(destination):
    # Read each input once. Neither arm inherits an existing binary, cache
    # entry or database from the checkout. Never reuse a previous trial.
    inputs = {name: (ROOT / name).read_bytes() for name in SCRIPTS}
    for folder in ("StoreApi", "CSharpX.Routing"):
        for path in (ROOT / "examples" / folder).iterdir():
            if path.suffix in (".csxx", ".csxxproj"):
                inputs[path.relative_to(ROOT).as_posix()] = path.read_bytes()
    if inputs[PROGRAM].count(SWITCH) != 1:
        raise ValueError("Expected exactly one opt-in burst flag")
    destination.mkdir(parents=True, exist_ok=False)
    (destination / "data").mkdir()
    for arm in ("A", "B"):
        for name, raw in inputs.items():
            if arm == "B" and name == PROGRAM:
                raw = raw.replace(SWITCH, ENABLED)
            target = destination / arm / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(raw)
            if name == PROGRAM:
                print(arm, "Program.csxx SHA-256", hashlib.sha256(raw).hexdigest())
    return destination / "A", destination / "B"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    stage(parser.parse_args().destination)
