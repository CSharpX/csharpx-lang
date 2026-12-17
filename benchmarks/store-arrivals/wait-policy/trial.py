"""Private StoreApi experiment. Run fixed, mixed or smoke. Append --verify to replay."""
from argparse import ArgumentParser
from array import array
from datetime import datetime, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import uuid

HERE = Path(__file__).resolve().parent
ARMS = {"A": HERE / "control", "B": HERE / "src"}
CC = HERE / "sdk/bin" / ("csxx.exe" if os.name == "nt" else "csxx")
DATA = HERE / "data"
TEMP = HERE / "temp"
DRIVERS = ["benchmarks/" + n + ".py" for n in (
    "store_api", "store_compare", "backend_soak", "store_arrivals", "analyze_store_tail",
    "store_series", "store_crud_gate")] + ["tools/verify_store_api.py", "tools/verify_soak.py"]
TASK = sys.argv[1] if len(sys.argv) > 1 else ""
SOURCE = ARMS[sys.argv[2]] if TASK in ("_build", "_measure") else ARMS["B"]
# Embeddable Python may point at src via python._pth. Pin the first import.
sys.path[:0] = [str(SOURCE / "benchmarks"), str(SOURCE / "tools")]
import store_series as series
import store_crud_gate as gate
from analyze_store_tail import unique_fields
from store_series import fixed, digest, write


def check(test, error):
    if not test:
        raise ValueError(error)


def now():
    return datetime.now(timezone.utc).isoformat()


def read(path):
    return json.loads(path.read_bytes(), object_pairs_hook=unique_fields)


def environment():
    check(sys.version_info >= (3, 11), "Use Python 3.11+")
    for variable in list(os.environ):
        if variable.startswith("CSXX_") and variable != "CSXX_CLANG":
            del os.environ[variable]
    for key in ("TEMP", "TMP", "TMPDIR"):
        os.environ[key] = str(TEMP)
    check(fixed.ROOT == series.ROOT == fixed.backend.ROOT == gate.compare.ROOT == SOURCE, "Wrong driver root")


def fingerprints():
    drivers = {k: digest(ARMS["A"] / k) for k in DRIVERS}
    check(drivers == {k: digest(ARMS["B"] / k) for k in DRIVERS}, "Different benchmark code")
    apps = {arm: {k: digest(v) for k, v in gate.compare.files(src).items()} for arm, src in ARMS.items()}
    key = "StoreApi/Program.csxx"
    before = (ARMS["A"] / "examples" / key).read_bytes()
    needle = b"replies.Writer, maintenance, steadyWait);"
    check(before.count(needle) == 1, "Unexpected control source")
    expected = dict(apps["A"])
    expected[key] = sha256(before.replace(needle, b"replies.Writer, maintenance, true);")).hexdigest()
    check(expected == apps["B"], "Expected exactly one change to the writer wait argument")
    return dict(sha256=digest(Path(__file__)), drivers=drivers, apps=apps)


def plan(kind, reverse):
    if kind == "mixed":
        return list(gate.PLAN)[::-1 if reverse else 1]
    if kind == "smoke":
        return [dict(name=n, arm=n[3], file=n, settings=s)
                for n, s, _ in series.plan("smoke", False)]
    # Use the two-location order to interleave two applications on ONE volume.
    per_arm = {a: iter(series.plan("sustained", False)) for a in ARMS}
    order = []
    for n, cfg, second in series.plan("sustained-volume", reverse):
        arm = "B" if second else "A"
        name, settings, _ = next(per_arm[arm])
        check(cfg == settings, "Inconsistent sustained schedules")
        order.append(dict(name=n, arm=arm, file=name, settings=cfg))
    check(all(next(i, None) is None for i in per_arm.values()), "Incomplete paired plan")
    return order


def child(out, *args):
    # Save driver output outside the raw series folder. Keep the console compact.
    with (out / "driver.log").open("ab") as log:
        proc = subprocess.run([sys.executable, "-Bu", str(HERE / "trial.py"), *map(str, args)],
                              cwd=HERE, stdout=log, stderr=subprocess.STDOUT)
    check(proc.returncode == 0, f"{args[0]} exited {proc.returncode}, see driver.log")


def arm_worker():
    _, arm, folder, scratch, *number = sys.argv[1:]
    out, work = Path(folder), Path(scratch)
    root = work / arm
    project = SOURCE / "examples/StoreApi"
    meta_path = root / "build.manifest"
    if TASK == "_build":
        root.mkdir()
        meta = dict(schema=1, flags=fixed.FLAGS, columns=list(fixed.Row._fields),
                    checkpoint_required=False, runner_sha256=digest(Path(fixed.__file__)),
                    drivers_sha256=fixed.dependencies(), platform=platform.platform(),
                    python=platform.python_version())
        fixed.build_application(SimpleNamespace(compiler=CC, project=project), root, meta)
        write(meta_path, meta)
        return
    item = read(out / "plan.manifest")["schedule"][int(number[0])]
    check(item["arm"] == arm, "Unexpected source tree")
    meta = read(meta_path)
    exe = root / "StoreApi/bin/Release" / ("StoreApi" + fixed.backend.EXE)
    report = dict(meta, settings=item["settings"], database_location=series.database_location(DATA), verified=False)
    check(digest(exe) == meta["binary_sha256"], "Executable changed")
    trial = work / item["name"]
    trial.mkdir()
    try:
        with series.database_workspace(DATA, trial) as db:
            fixed.run_application(SimpleNamespace(**item["settings"], limits={}), trial, report, db, exe)
        report["verified"] = report["complete"]
        fixed.verify(report, project, CC, database_dir=DATA)
    except Exception as exc:
        report.update(verified=False, error=getattr(exc, "category", type(exc).__name__))
        raise
    finally:
        write(out / arm / (item["file"] + ".json"), report)
    q = report["summary"]
    write(trial / "counts", dict(completed=q["completed"], dropped=q["dropped"]))


def mixed_worker():
    clients, dest = int(sys.argv[2]), sys.argv[3]
    slots, records = gate.PLAN[clients]
    sys.argv = ["store_compare.py", "--compiler", str(CC), "--baseline", str(ARMS["A"]),
                "--database-dir", str(DATA), "--workers", "4", "--clients", str(clients),
                "--slots", str(slots), "--records", str(records), "--rounds", "12",
                "--sqlite-samples", "2", "--sqlite-tail", "--output", dest]
    gate.compare.main()


def progress(out, phase, **info):
    event = dict(utc=now(), phase=phase, **info)
    line = json.dumps(event, allow_nan=False)
    with (out / "events.jsonl").open("a", encoding="utf-8") as f:
        f.write(line + "\n")
    (out / "progress.tmp").write_text(line + "\n", encoding="utf-8")
    os.replace(out / "progress.tmp", out / "progress.json")
    print(line, flush=True)


def subplan(p, arm):
    return dict(schema=1, series=p["id"] + "-" + arm, mode="sustained", reverse=False,
                series_sha256=digest(Path(series.__file__)), analyzer_sha256=digest(Path(series.tail.__file__)),
                interleaved_by=p["provenance"]["sha256"], reports=[])


def record(out, p):
    write(out / "plan.manifest", p)
    entries = []
    schedule = p["schedule"]
    for_arm = {a: [] for a in ARMS}
    if p["kind"] == "mixed":
        for n in schedule:
            t = now()
            progress(out, "mixed", clients=n, rounds=12, profiles=2)
            path = out / f"paired-{n}.json"
            child(out, "_mixed", n, path)
            entries.append(dict(name=path.name, sha256=digest(path), start_utc=t))
            progress(out, "mixed_done", clients=n)
    else:
        with TemporaryDirectory(dir=TEMP, prefix="pair-") as folder:
            scratch = Path(folder)
            for arm in ARMS:
                (out / arm).mkdir()
                if p["kind"] == "fixed":
                    write(out / arm / "plan.manifest", subplan(p, arm))
                progress(out, "build", arm=arm)
                child(out, "_build", arm, out, scratch)
            for i, item in enumerate(schedule):
                arm, name = item["arm"], item["name"]
                t = now()
                progress(out, "trial", index=i+1, total=len(schedule), trial=name)
                child(out, "_measure", arm, out, scratch, i)
                path = out / arm / (item["file"] + ".json")
                entry = dict(name=name, sha256=digest(path), start_utc=t)
                entries.append(entry)
                for_arm[arm].append(dict(entry, name=item["file"]))
                progress(out, "trial_done", trial=name, **read(scratch / name / "counts"))
        if p["kind"] == "fixed":
            for arm in ARMS:
                write(out / arm / "results.manifest", dict(subplan(p, arm), reports=for_arm[arm]))
    write(out / "results.manifest", dict(p, reports=entries))


def replay_fixed(out, p, entries, compiler, data):
    trials, binaries, durations = [], {}, {}
    seen, previous, identity = set(), 0, None
    for arm in ARMS:
        scheduled = [v for v in p["schedule"] if v["arm"] == arm]
        check({x.stem for x in (out / arm).glob("*.json")} == {v["file"] for v in scheduled},
              "Missing or extra raw trials")
        if p["kind"] == "fixed":
            per_arm = [dict(e, name=t["file"]) for t, e in zip(p["schedule"], entries, strict=True)
                       if t["arm"] == arm]
            start = subplan(p, arm)
            check(start == read(out / arm / "plan.manifest") and
                  dict(start, reports=per_arm) == read(out / arm / "results.manifest"), "Arm manifest mismatch")
    for t, e in zip(p["schedule"], entries, strict=True):
        arm = t["arm"]
        path = out / arm / (t["file"] + ".json")
        sha = digest(path)
        check(e["name"] == t["name"] and e["sha256"] == sha and sha not in seen, "Trial hash or order mismatch")
        seen.add(sha)
        r = read(path)
        # Both sets of drivers and the routing tree are byte-identical.
        fixed.verify(r, ARMS[arm] / "examples/StoreApi", compiler, database_dir=data)
        check(r["settings"] == t["settings"] and r["runner_sha256"] == digest(Path(fixed.__file__))
              and r["sources_sha256"] == p["provenance"]["apps"][arm] and not r["timing_gate"]["limits"]
              and not r["checkpoint_required"] and "error" not in r, "Settings or sources changed")
        check(r["compiler_sha256"] == p["compiler_sha256"] and r["database_location"] == p["location"],
              "Compiler or placement changed")
        meta = [r[k] for k in ("compiler", "python", "platform")]
        if identity is None:
            identity = meta
        check(meta == identity and binaries.setdefault(arm, r["binary_sha256"]) == r["binary_sha256"],
              "Environment or binary changed")
        lo, hi = r["seed_ns"]
        check(previous < lo <= hi <= r["epoch_ns"], "Invalid or overlapping paired runs")
        previous = r["epoch_ns"] + max(row[1] if row[3] is None else row[3] for row in r["rows"])
        q = series.assess(t["name"], sha, r)
        key = f"{arm}-{q['rate']}"
        if q["dropped"]:
            durations[key] = None
        elif durations.setdefault(key, array("q")) is not None:
            durations[key].extend(row[3] - row[0] for row in r["rows"])
        trials.append(dict(q, arm=arm, file=str(path.relative_to(out).as_posix())))
        del r
    pooled = {key: gate.compare.distribution(times) if times is not None else None
              for key, times in durations.items()}
    guards = {}
    if p["kind"] == "fixed" and all(pooled[k] for k in ("A-400", "B-400")):
        for metric in ("p99_ms", "p999_ms"):
            guards[metric] = gate.guard(pooled["A-400"][metric], pooled["B-400"][metric])
    passed = {arm: all(v["status"] == "ok" for v in trials if v["arm"] == arm) for arm in ARMS}
    controls = p["kind"] == "smoke" or (len(guards) == 2 and all(g["passed"] for g in guards.values()))
    return dict(arm_passed=passed, controls_400=guards, pooled=pooled, binary_sha256=binaries,
                trials=trials, passed=all(passed.values()) and controls)


def replay(out, kind, live):
    p = read(out / "plan.manifest")
    check(p["schema"] == 1 and p["kind"] == kind and type(p["reverse"]) is bool and
          p["schedule"] == plan(kind, p["reverse"]) and p["provenance"] == fingerprints()
          and p["location"]["custom"], "Changed plan, placement or sources")
    end = read(out / "results.manifest")
    entries = end.pop("reports")
    check(p == end and len(entries) == len(p["schedule"]), "Partial or mismatched results")
    compiler = CC if live or CC.exists() else None
    data = DATA if live else None
    common = dict(schema="store-pair-v1", kind=kind, series=p["id"], compiler_sha256=p["compiler_sha256"],
                  database_location=p["location"], manifest_sha256=digest(out / "results.manifest"))
    if kind != "mixed":
        return dict(**common, **replay_fixed(out, p, entries, compiler, data))
    paths = {n: out / f"paired-{n}.json" for n in gate.PLAN}
    for n, entry in zip(p["schedule"], entries, strict=True):
        check(paths[n].name == entry["name"] and digest(paths[n]) == entry["sha256"], "CRUD digest mismatch")
    verdict = gate.evaluate(list(paths.values()), ARMS["A"], compiler, data)
    ident = verdict["identity"]
    check(ident["compiler_sha256"] == p["compiler_sha256"] and ident["database_location"] == p["location"]
          and ident["database_location"]["custom"], "CRUD location or compiler changed")
    check([r["clients"] for r in sorted(verdict["reports"], key=lambda r: r["start_ns"])] == p["schedule"],
          "CRUD order mismatch")
    return dict(**common, crud=verdict, passed=verdict["passed"])


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=("fixed", "mixed", "smoke"))
    parser.add_argument("--verify", action="store_true")
    parser.add_argument("--reverse", action="store_true", help="Collect with reversed order")
    parser.add_argument("--output", type=Path, help="Fresh collection directory or existing replay directory")
    args = parser.parse_args()
    out = (args.output or HERE / "results" / args.kind).resolve()
    if args.verify:
        check(not args.reverse, "Replay infers the order from plan.manifest")
    else:
        check(DATA.is_dir() and TEMP.is_dir() and not DATA.samefile(TEMP), "Create separate data and temp folders")
        out.mkdir(parents=True)
    try:
        if not args.verify:
            p = dict(schema=1, id=uuid.uuid4().hex, kind=args.kind, reverse=args.reverse,
                     compiler_sha256=digest(CC), location=series.database_location(DATA),
                     schedule=plan(args.kind, args.reverse), provenance=fingerprints())
            record(out, p)
            progress(out, "verify", kind=args.kind)
        result = replay(out, args.kind, not args.verify)
        if args.verify:
            check(read(out / "verdict.json") == result, "Recorded verdict differs from replay")
        else:
            write(out / "verdict.json", result)
            progress(out, "complete", passed=result["passed"], kind=args.kind)
        if args.kind == "mixed":
            for row in result["crud"]["reports"]:
                for v in row["metrics"]:
                    print(f"{row['clients']} {v['group']} {v['metric']} {v['change_percent']:+.2f}% {v['passed']}")
        else:
            for r in result["trials"]:
                print(r["name"], r["status"], *r["failures"])
            print("Arm passes", result["arm_passed"])
        return 0 if result["passed"] else 1
    except Exception as exc:
        if not args.verify:
            progress(out, "failed", error=type(exc).__name__, message=str(exc)[:240])
        raise


if __name__ == "__main__":
    try:
        environment()
        if TASK in ("_measure", "_build"):
            arm_worker()
        elif TASK == "_mixed":
            mixed_worker()
        else:
            sys.exit(main())
    except Exception as exc:
        print(f"{type(exc).__name__}: {str(exc)[:500]}", file=sys.stderr, flush=True)
        sys.exit(2)
