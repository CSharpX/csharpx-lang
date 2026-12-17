"""Repeat diagnostic StoreApi trials with one native executable and fresh databases."""

import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import platform
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import uuid

import store_arrivals as fixed
from backend_soak import ROOT, EXE, database_location, database_workspace, digest, require

MODES = ("repeat", "clients", "volume", "workers", "sweep", "smoke", "fewer-clients", "single-worker")
SWEEP = (400, 600, 800, 1000, 1100, 1200, 1300, 1500, 2000)


def plan(mode, reverse):
    """Return the full sequence before measuring anything. Never adapt to a slow round."""
    if mode == "smoke":
        trials = [("A", 64, 1), ("B", 64, 1)]
    elif mode == "volume":
        # Same binary throughout both blocks. Invert the sequence halfway through.
        a, b = ("BAAB", "ABBA") if reverse else ("ABBA", "BAAB")
        trials = [(arm, rate, 120) for rate, order in
                  [(1200, a + b), (400, a), (1200, b + a), (400, b)] for arm in order]
    elif mode == "sweep":
        rates = SWEEP[::-1] if reverse else SWEEP
        trials = [("A", rate, 30) for rate in (*rates, *rates[::-1])]
    else:
        require(mode in MODES, "settings", "Unknown series")
        arms = "BAABABBA" if reverse else "ABBABAAB"
        rates = (1200,)
        if mode == "repeat":
            rates = (400, 1200) if reverse else (1200, 400)
        trials = [(arm, rate, 30 if rate == 400 else 15) for rate in rates for arm in arms]
    for i, (arm, rate, seconds) in enumerate(trials, 1):
        variant = arm == "B"
        settings = dict(rate=rate, seconds=seconds, backlog=rate,
                        clients={"clients": 64, "fewer-clients": 16}.get(mode, 32) if variant else 32,
                        workers={"workers": 8, "single-worker": 1}.get(mode, 4) if variant else 4,
                        slots=64, sqlite_tail=True, passive_checkpoint=False)
        yield f"{i:02}-{arm}-{rate}", settings, mode == "volume" and variant


def write(path, data):
    with path.open("x", encoding="utf-8") as f:
        json.dump(data, f, allow_nan=False)
        f.write("\n")


def measure(args):
    folder = args.output
    folder.mkdir(parents=True)
    manifest = dict(schema=1, series=uuid.uuid4().hex, mode=args.mode, reverse=args.reverse,
                    series_sha256=digest(Path(__file__)), reports=[])
    write(folder / "plan.manifest", manifest)
    with TemporaryDirectory(prefix="CSharpX fixed series ") as temp:
        root = Path(temp).resolve()
        metadata = dict(schema=1, flags=fixed.FLAGS, columns=list(fixed.Row._fields),
                        checkpoint_required=False, runner_sha256=digest(Path(fixed.__file__)),
                        drivers_sha256=fixed.dependencies(), platform=platform.platform(),
                        python=platform.python_version())
        exe = fixed.build_application(args, root, metadata)
        for name, settings, other in plan(args.mode, args.reverse):
            path = folder / (name + ".json")
            parent = args.alternate_dir if other else args.database_dir
            work = root / name
            work.mkdir()
            require(digest(exe) == metadata["binary_sha256"], "series", "Native binary changed")
            report = dict(metadata, settings=settings, database_location=database_location(parent),
                          verified=False)
            run = SimpleNamespace(**settings, limits={})
            start = datetime.now(timezone.utc).isoformat()
            try:
                with database_workspace(parent, work) as db_root:
                    fixed.run_application(run, work, report, db_root, exe)
                report["verified"] = report["complete"]
                fixed.verify(report, args.project, args.compiler, database_dir=parent)
            except Exception as exc:
                report.update(verified=False, error=getattr(exc, "category", type(exc).__name__))
                raise
            finally:
                write(path, report)
            manifest["reports"].append(dict(name=name, sha256=digest(path), start_utc=start))
            q = report["summary"]
            print(name, "completed", q["completed"], "dropped", q["dropped"],
                  "scheduled ms", q["scheduled"] if report["complete"] else "incomplete", flush=True)
    write(folder / "results.manifest", manifest)


def replay(args):
    folder = args.verify or args.output
    start = json.loads((folder / "plan.manifest").read_bytes())
    end = json.loads((folder / "results.manifest").read_bytes())
    entries = end["reports"]
    require(dict(end, reports=[]) == start and start["schema"] == 1 and
            start["series_sha256"] == digest(Path(__file__)) and
            start["mode"] == args.mode and start["reverse"] is args.reverse,
            "series", "Mismatched series or runner")
    schedule = list(plan(args.mode, args.reverse))
    require(len(entries) == len(schedule) and {p.stem for p in folder.glob("*.json")} ==
            {name for name, _, _ in schedule}, "series", "Missing or extra trials")
    first = None
    placements = {}
    dropped = 0
    seen = set()
    last_ns = 0
    for (name, settings, other), entry in zip(schedule, entries):
        path = folder / (name + ".json")
        sha = digest(path)
        require(entry["name"] == name and entry["sha256"] == sha and sha not in seen,
                "series", "Changed or duplicated report")
        seen.add(sha)
        r = json.loads(path.read_bytes())
        parent = args.alternate_dir if other else args.database_dir
        fixed.verify(r, args.project, args.compiler, database_dir=parent)
        meta = [r[k] for k in ("compiler_sha256", "binary_sha256", "platform", "python")]
        if first is None:
            first = meta
        seed_start, seed_end = r["seed_ns"]
        require(r["settings"] == settings and r["runner_sha256"] == digest(Path(fixed.__file__))
                and first == meta and last_ns < seed_start <= seed_end <= r["epoch_ns"],
                "series", "Incompatible binary, driver, parameters or time range")
        last_ns = r["epoch_ns"] + max(release if end is None else end
                                      for _, release, _, end, *_ in r["rows"])
        location = r["database_location"]
        require(placements.setdefault(other, location) == location and (not other or location["custom"]),
                "series", "Inconsistent data placement")
        dropped += r["summary"]["dropped"]
    if args.mode == "volume" and placements[False] == placements[True]:
        print("Warning: redacted placement metadata cannot distinguish these directories.")
    print(f"Replayed {len(entries)} trials with one executable. Drops: {dropped}.")
    require(not dropped or args.allow_drops, "series", "Incomplete overload series")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path)
    parser.add_argument("--project", type=Path, default=ROOT / "examples/StoreApi")
    parser.add_argument("--database-dir", type=Path)
    parser.add_argument("--alternate-dir", type=Path)
    parser.add_argument("--mode", choices=MODES, required=True)
    parser.add_argument("--reverse", action="store_true")
    parser.add_argument("--allow-drops", action="store_true")
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path)
    action.add_argument("--verify", type=Path)
    args = parser.parse_args()
    if args.mode != "volume" and args.alternate_dir:
        parser.error("--alternate-dir requires --mode volume")
    if args.output:
        if sys.platform == "win32" and sys.version_info < (3, 11):
            parser.error("Use Python 3.11+ on Windows")
        if args.mode == "volume" and not args.alternate_dir:
            parser.error("--mode volume requires --alternate-dir for measurement")
        for p in (args.database_dir, args.alternate_dir):
            if p and not p.is_dir():
                parser.error("Use existing database directories")
        if args.database_dir and args.alternate_dir and args.database_dir.samefile(args.alternate_dir):
            parser.error("Use distinct database directories")
        args.compiler = (args.compiler or ROOT / "target/release" / ("csxx" + EXE)).resolve(strict=True)
        measure(args)
    replay(args)


if __name__ == "__main__":
    main()
