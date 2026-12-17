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

import analyze_store_tail as tail
import store_arrivals as fixed
from backend_soak import ROOT, EXE, database_location, database_workspace, digest, require

SUSTAINED = ("sustained", "sustained-volume")
VOLUMES = ("volume", "sustained-volume")
MODES = ("repeat", "clients", "volume", "workers", "sweep", "smoke", "fewer-clients", "single-worker", *SUSTAINED)
# The experimental two-volume driver at 488b989 called the long plan
# "volume". Accept that pinned plan only during sustained-volume replay.
LONG_RUNNER = "625f6352b82b62ad98939c360afc9ede89ccfd2bd141f1d73c80edbd26264b08"
# At 7fbcc69 the same plans used the previous arrival clock.
PRE_RAW_SERIES = "fbd168e5b3a569df2a3bda37db6459b816ed2c24aa33827bec34c2d029a3b511"
SWEEP = (400, 600, 800, 1000, 1100, 1200, 1300, 1500, 2000)


def plan(mode, reverse):
    """Return the full sequence before measuring anything. Never adapt to a slow round."""
    if mode == "smoke":
        trials = [("A", 64, 1), ("B", 64, 1)]
    elif mode in SUSTAINED:
        a, b = ("BAAB", "ABBA") if reverse else ("ABBA", "BAAB")
        trials = [(arm, rate, 120) for rate, order in
                  [(1200, a + b), (400, a), (1200, b + a), (400, b)]
                  for arm in order if mode == "sustained-volume" or arm == "A"]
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
        yield f"{i:02}-{arm}-{rate}", settings, mode in VOLUMES and variant


def write(path, data):
    with path.open("x", encoding="utf-8") as f:
        json.dump(data, f, allow_nan=False)
        f.write("\n")


def measure(args):
    folder = args.output
    folder.mkdir(parents=True)
    manifest = dict(schema=1, series=uuid.uuid4().hex, mode=args.mode, reverse=args.reverse,
                    series_sha256=digest(Path(__file__)), reports=[])
    if args.mode in SUSTAINED:
        manifest["analyzer_sha256"] = digest(Path(tail.__file__))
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


def assess(name, sha, report):
    """Return compact per-trial evidence. A complete low-rate control has no SLA."""
    high = report["settings"]["rate"] == 1200
    trial = tail.analyze(report, gate=high)
    timing = trial.get("latency", {})
    queue = trial["queue"]
    return dict(name=name, report_sha256=sha, database_location=report["database_location"],
                rate=report["settings"]["rate"], gate_1200=high,
                status=trial["status"], failures=trial["failures"], dropped=trial["dropped"],
                completed=trial["completed"], goodput_rps=trial["goodput_rps"],
                scheduled=timing.get("scheduled"), dispatch_lag=timing.get("dispatch_lag"),
                queue_peak=queue["peak"], recovery=queue["recovery"], recovery_ns=queue["recovery_ns"])


def check_verdict(start, trials, output):
    failed = [trial for trial in trials if trial["status"] != "ok"]
    result = dict(schema="store-volume-v1", series=start["series"], passed=not failed,
                  analyzer_sha256=digest(Path(tail.__file__)), trials=trials)
    for trial in trials:
        print(trial["name"], trial["status"], *trial["failures"])
    if output:
        write(output, result)
    require(not failed, "volume", f"{len(failed)} of {len(trials)} trials missed the volume checks")


def replay(args):
    folder = args.verify or args.output
    start = json.loads((folder / "plan.manifest").read_bytes())
    end = json.loads((folder / "results.manifest").read_bytes())
    entries = end["reports"]
    legacy = (args.mode == "sustained-volume" and start["mode"] == "volume"
              and start["series_sha256"] == LONG_RUNNER)
    old_clock = legacy or start["series_sha256"] == PRE_RAW_SERIES
    runner = fixed.SERIES_RUNNER if old_clock else digest(Path(fixed.__file__))
    original = (start["mode"] == args.mode and start["series_sha256"] in (digest(Path(__file__)), PRE_RAW_SERIES) and
                (args.mode not in SUSTAINED or start.get("analyzer_sha256") == digest(Path(tail.__file__))))
    require(dict(end, reports=[]) == start and start["schema"] == 1 and
            (original or legacy) and start["reverse"] is args.reverse,
            "series", "Mismatched series or runner")
    schedule = list(plan(args.mode, args.reverse))
    require(len(entries) == len(schedule) and {p.stem for p in folder.glob("*.json")} ==
            {name for name, _, _ in schedule}, "series", "Missing or extra trials")
    first = None
    verdicts = []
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
        require(r["settings"] == settings and r["runner_sha256"] == runner
                and first == meta and last_ns < seed_start <= seed_end <= r["epoch_ns"],
                "series", "Incompatible binary, driver, parameters or time range")
        last_ns = r["epoch_ns"] + max(release if end is None else end
                                      for _, release, _, end, *_ in r["rows"])
        location = r["database_location"]
        require(placements.setdefault(other, location) == location and (not other or location["custom"]),
                "series", "Inconsistent data placement")
        if args.mode in SUSTAINED:
            require(args.mode != "sustained" or location["custom"], "volume", "Missing selected directory")
            verdicts.append(assess(name, sha, r))
        dropped += r["summary"]["dropped"]
    if args.mode in VOLUMES and placements[False] == placements[True]:
        print("Warning: redacted placement metadata cannot distinguish these directories.")
    print(f"Replayed {len(entries)} trials with one executable. Drops: {dropped}.")
    if args.mode in SUSTAINED:
        check_verdict(start, verdicts, args.verdict)
    else:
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
    parser.add_argument("--verdict", type=Path,
                        help="New JSON outside the series directory for sustained checks")
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path)
    action.add_argument("--verify", type=Path)
    args = parser.parse_args()
    if args.mode not in VOLUMES and args.alternate_dir:
        parser.error("--alternate-dir requires a two-volume mode")
    if args.mode in SUSTAINED and args.allow_drops:
        parser.error("Sustained checks require every arrival")
    if args.verdict:
        if args.mode not in SUSTAINED:
            parser.error("--verdict requires a sustained check")
        folder = (args.output or args.verify).resolve()
        if (args.verdict.exists() or not args.verdict.parent.is_dir() or
                args.verdict.resolve().is_relative_to(folder)):
            parser.error("Choose a new verdict path outside the series in an existing directory")
    if args.output:
        if sys.platform == "win32" and sys.version_info < (3, 11):
            parser.error("Use Python 3.11+ on Windows")
        if args.mode in VOLUMES and not args.alternate_dir:
            parser.error("Two-volume modes require --alternate-dir for measurement")
        if args.mode == "sustained" and not args.database_dir:
            parser.error("Select an existing database parent with --database-dir")
        for p in (args.database_dir, args.alternate_dir):
            if p and not p.is_dir():
                parser.error("Use existing database directories")
        if args.database_dir and args.alternate_dir and args.database_dir.samefile(args.alternate_dir):
            parser.error("Use distinct database directories")
        args.compiler = (args.compiler or ROOT / "target/release" / ("csxx" + EXE)).resolve(strict=True)
        measure(args)
    try:
        replay(args)
    except fixed.backend.Failure as exc:
        parser.exit(1, f"Series check failed. {exc}\n")


if __name__ == "__main__":
    main()
