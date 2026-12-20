"""Collect the append-window comparison on a private volume, one process at a time."""

import argparse
from pathlib import Path
import shutil
import subprocess
import sys

import stage

sys.path.insert(0, str(stage.ROOT / "benchmarks"))
from store_paired_arrivals import plan
from store_crud_gate import PLAN


def prepare(work, rate_window=False):
    work.mkdir()
    (work / "data").mkdir()
    candidate = work / ("C" if rate_window else "B")
    project = stage.stage(candidate, rate_window)
    for folder, scripts in (
        ("benchmarks", ("store_arrivals", "store_compare", "store_api", "backend_soak",
                        "store_crud_gate", "store_paired_arrivals", "analyze_store_tail",
                        "store_commit_overlap")),
        ("tools", ("verify_store_api", "verify_soak")),
    ):
        (candidate / folder).mkdir()
        for script in scripts:
            name = folder + "/" + script + ".py"
            shutil.copyfile(stage.ROOT / name, candidate / name)
    baseline = work / "A"
    shutil.copytree(candidate, baseline)
    original = stage.ROOT / "examples/StoreApi/Notes.csxx"
    raw = original.read_bytes()
    expected = stage.variant(raw.decode().replace("\r\n", "\n"), rate_window)
    if expected.encode() != (project / original.name).read_bytes():
        raise ValueError("StoreApi changed during staging")
    (baseline / "examples/StoreApi/Notes.csxx").write_bytes(raw)
    return baseline, candidate


def collect(work, compiler, smoke, rate_window=False, burst_window=False, drain_ready=False):
    if burst_window or drain_ready:
        script = stage.HERE.parent / "burst-window/stage.py"
        options = ["--drain-ready"] if drain_ready else []
        subprocess.run([sys.executable, "-B", script, work, *options], check=True)
        a, b = work / "A", work / "B"
    else:
        a, b = prepare(work, rate_window)
    # Report names and replay always use B for the selected candidate.
    arms = {"A": a, "B": b}
    policy = "E" if drain_ready else "D" if burst_window else b.name
    print(f"Candidate arm B uses policy {policy}", flush=True)
    shared = ["--compiler", compiler, "--database-dir", work / "data"]

    def measure(root, script, path, *options):
        print(path.relative_to(work), flush=True)
        command = [sys.executable, "-B", root / "benchmarks" / script, *shared, "--workers", "4",
                   *map(str, options)]
        subprocess.run([*command, "--output", path], cwd=root, check=True)
        if script != "backend_soak.py":
            subprocess.run([*command, "--verify", path], cwd=root, check=True)

    for period in (1,) if smoke else (1, 2):
        fixed = work / f"fixed-{period}"
        fixed.mkdir()
        for filename, arm, rate in list(plan(period))[:2 if smoke else None]:
            measure(arms[arm], "store_arrivals.py", fixed / filename, "--clients", 32, "--slots", 64,
                    "--rate", rate, "--backlog", rate, "--seconds", 2 if smoke else 120, "--sqlite-tail")
        mixed = work / f"mixed-{period}"
        mixed.mkdir()
        for clients in (8,) if smoke else ((8, 32) if period == 1 else (32, 8)):
            slots, records = PLAN[clients]
            measure(b, "store_compare.py", mixed / f"paired-{clients}.json", "--baseline", a,
                    "--clients", clients, "--slots", slots, "--records", 64 if smoke else records,
                    "--rounds", 2 if smoke else 12, "--sqlite-samples", 2, "--sqlite-tail")
    if smoke:
        print("Smoke only. No latency decision.")
        return 0
    measure(b, "backend_soak.py", work / "soak.json", "--seconds", 120, "--clients", 8,
            "--sqlite-tail", "--summary", "--max-wal-mib", 32, "--deadline-seconds", 780)
    # Report all three latency decisions even when the first one misses a budget.
    verdicts = []
    for period in (1, 2):
        mixed = work / f"mixed-{period}"
        verdicts.append(subprocess.call([
            sys.executable, "-B", b / "benchmarks/store_crud_gate.py", *shared, "--baseline", a,
            "--windows-volume",
            "--verdict", work / f"crud-{period}.json", mixed / "paired-8.json", mixed / "paired-32.json"]))
    verdicts.append(subprocess.call([
        sys.executable, "-B", b / "benchmarks/store_paired_arrivals.py", *shared,
        "--baseline", a / "examples/StoreApi", "--candidate", b / "examples/StoreApi",
        "--output", work / "fixed.json", work / "fixed-1", work / "fixed-2"]))
    return max(verdicts) if all(code in (0, 1) for code in verdicts) else 2


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path, help="New directory under an existing private test directory")
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--smoke", action="store_true")
    policy = parser.add_mutually_exclusive_group()
    policy.add_argument("--rate-window", action="store_true", help="Compare A with rate-sensitive policy C")
    policy.add_argument("--burst-window", action="store_true", help="Compare A with guarded burst policy D")
    policy.add_argument("--drain-ready", action="store_true", help="Compare A with queue draining policy E")
    args = parser.parse_args()
    if not args.smoke and sys.platform != "win32":
        parser.error("The fixed-arrival decision requires a Windows volume. Use --smoke on other hosts.")
    raise SystemExit(collect(args.work.resolve(), args.compiler.resolve(strict=True), args.smoke,
                             args.rate_window, args.burst_window, args.drain_ready))
