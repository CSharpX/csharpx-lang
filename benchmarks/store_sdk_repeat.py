"""Quantify run-to-run variation on the same StoreApi binaries.

Use the two SDKs pinned in store_sdk_crossover, with only the current app.
The 8-client settings match the two observed write-tail spikes. Within
each balanced block, A and C run one identical executable, B and D the
other. The process and database are new for every sample.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import platform
import re
import shutil
from statistics import median
from tempfile import TemporaryDirectory

import store_sdk_crossover as cross
from sdk_artifacts import ROOT, digest, host, require, unpack_sdk, write_json
from release_evidence import read

crud = cross.crud
VERSIONS = (cross.PUBLIC, cross.BETA)
SOURCE = {"A": cross.PUBLIC, "B": cross.BETA, "C": cross.PUBLIC, "D": cross.BETA}
CLIENTS, SLOTS, RECORDS, WORKERS = 8, 32, 1024, 4
SETS = 6


def plan(trial):
    require(type(trial) is int and trial in (1, 2, 3), "Unexpected trial")
    order = cross.ORDERS[:4]
    shift = trial - 1
    blocks = list(order[shift:] + order[:shift]) * SETS
    return dict(trial=trial, sources=SOURCE, driver=digest(Path(__file__)), blocks=blocks,
                build_order=list(reversed(VERSIONS)) if trial == 2 else list(VERSIONS),
                settings=crud.settings(CLIENTS, WORKERS, SLOTS, RECORDS, len(blocks), 0, True, False))


def collect(packages, trial, work):
    config = plan(trial)
    paths, binaries = {}, {}
    # Rebuild at the same source path. Keep the executables at fixed
    # paths throughout the experiment, one file for each pair of labels.
    for index, version in enumerate(config["build_order"]):
        location = work / "project"
        location.mkdir()
        binary, meta = crud.build(packages[version].compiler, ROOT, location)
        path = work / str(index) / binary.name
        path.parent.mkdir()
        shutil.copy2(binary, path)
        paths[version] = path
        binaries[version] = digest(path)
        require(binaries[version] == meta["binary_sha256"], "Changed executable")
        shutil.rmtree(location)
    rows, warm = crud.bench.records(RECORDS), crud.bench.records(2 * CLIENTS)
    args = argparse.Namespace(clients=CLIENTS, slots=SLOTS, workers=WORKERS,
                              sqlite_tail=True, passive_checkpoint=False)
    result = dict(platform=platform.platform(), python=platform.python_version(),
                  plan=config, placement=crud.backend_soak.database_location(None),
                  binaries=binaries, blocks=[])
    with ThreadPoolExecutor(CLIENTS) as pool:
        for index, order in enumerate(config["blocks"], 1):
            block = []
            for arm in order:
                version = SOURCE[arm]
                binary = paths[version]
                db = work / f"{index}-{arm}.db"
                require(not db.exists() and digest(binary) == binaries[version], "Reused DB or changed binary")
                # A connection failure invalidates the whole trial. Never
                # resubmit a request or splice different processes together.
                sample = crud.measure(pool, binary, db, rows, warm, args, arm, work)
                block.append(dict(arm=arm, binary=binaries[version], elapsed_ns=sample["elapsed_ns"],
                                  latency_ns=sample["latency_ns"], trace=sample["sqlite_tail"]["raw"]))
            result["blocks"].append(block)
            print("Completed", index, order, flush=True)
    require(all(digest(paths[v]) == binaries[v] for v in VERSIONS), "Executable changed")
    return result


def pool_writes(samples):
    return crud.distribution(t for sample in samples for verb in crud.WRITES for t in sample["latency_ns"][verb])


def replay(raw, trial, *, windows=True):
    config = plan(trial)
    require(raw["plan"] == config and (not windows or raw["platform"].startswith("Windows-")), "Wrong trial or host")
    require(crud.backend_soak.valid_database_location(raw["placement"]) and not raw["placement"]["custom"],
            "Unexpected database placement")
    binaries = raw["binaries"]
    require(set(binaries) == set(VERSIONS) and len(set(binaries.values())) == 2
            and all(re.fullmatch("[a-f0-9]{64}", x) for x in binaries.values()), "Expected two builds")
    samples, combined = {arm: [] for arm in SOURCE}, {version: [] for version in VERSIONS}
    seen, end = set(), 0
    for order, block in zip(config["blocks"], raw["blocks"], strict=True):
        require([s["arm"] for s in block] == list(order), "Wrong block order")
        for item in block:
            arm = item["arm"]
            require(item["binary"] == binaries[SOURCE[arm]], "Wrong executable")
            trace, elapsed = item["trace"], item["elapsed_ns"]
            require(trace["warmup_ns"][0] > end, "Unexpected clock order")
            end = trace["start_ns"] + elapsed
            times = item["latency_ns"]
            sample = crud.sample(times, elapsed, CLIENTS, RECORDS, trace)
            key = tuple(t for method in crud.VERBS for t in times[method])
            require(key not in seen, "Repeated timings")
            seen.add(key)
            samples[arm].append(sample)
        for version in VERSIONS:
            combined[version].append(pool_writes(samples[a][-1] for a in SOURCE if SOURCE[a] == version))
    stats = cross.contrasts(samples)
    stats["sdk"] = {}
    for key in ("p99_ms", "p999_ms"):
        pairs = zip(combined[cross.PUBLIC], combined[cross.BETA], strict=True)
        deltas = [round(y[key] - x[key], 6) for x, y in pairs]
        pooled = [pool_writes(s for a in SOURCE if SOURCE[a] == v for s in samples[a]) for v in VERSIONS]
        before, after = (p[key] for p in pooled)
        stats["sdk"][key] = dict(before_ms=before, after_ms=after, change_percent=100*(after-before)/before,
                                 paired_ms=deltas, median_ms=median(deltas), interval=crud.median_interval(deltas),
                                 over_100ms=[p["over_100ms"] for p in pooled])
    stats["processes"] = len(seen)
    stats["requests"] = len(seen)*RECORDS*4
    return stats


def verify(report, expected, trial):
    require(report["inputs"] == expected, "Wrong input SDK or source files")
    stats = replay(report["raw"], trial)
    require(stats == report["stats"], "Recomputed report differs")
    print("Replayed", stats["requests"], "requests in", stats["processes"], "fresh processes")
    for label in ("AC", "BD"):
        print("Identical executable", label, stats["contrasts"][label]["writes_p999_ms"]["change_percent"])
    print("Two SDKs", stats["sdk"]["p999_ms"])
    print("Hosted diagnostic only. The physical-volume checks are separate.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("previous", "candidate", "control"):
        parser.add_argument(key, type=Path)
    parser.add_argument("--trial", type=int, required=True, choices=(1, 2, 3))
    option = parser.add_mutually_exclusive_group(required=True)
    option.add_argument("--out", type=Path)
    option.add_argument("--verify", type=Path)
    args = parser.parse_args()
    expected = cross.inputs(args.previous, args.candidate, args.control)
    if args.verify:
        verify(read(args.verify), expected, args.trial)
        return
    require(not args.out.exists() and host() == cross.WINDOWS, "Use a new output on Windows x64")
    with TemporaryDirectory(prefix="store-repeat-") as tmp:
        work = Path(tmp).resolve()
        packages = {}
        for folder, version in zip((args.previous, args.candidate), VERSIONS, strict=True):
            package = expected["sdks"][version]
            packages[version] = unpack_sdk(folder / package["file"], work/version)
            require(packages[version].identity() == package, "Unexpected SDK")
        raw = collect(packages, args.trial, work)
        write_json(args.out, dict(inputs=expected, raw=raw, stats=replay(raw, args.trial)))
        verify(read(args.out), expected, args.trial)


if __name__ == "__main__":
    main()
