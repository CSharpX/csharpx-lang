"""Separate the effect of an SDK upgrade from the Windows StoreApi source comparison.

The four arms cross 0.28 and current StoreApi sources with the pinned public
SDK and the CI-built beta. This is an isolated hosted experiment. It cannot
qualify a physical volume or change the main workflow's latency guard.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import platform
import re
from statistics import median
from tempfile import TemporaryDirectory

import store_compare as crud
from release_evidence import identity, read
from sdk_artifacts import ROOT, digest, host, require, unpack_sdk, write_json

WINDOWS = "x86_64-pc-windows-msvc"
PUBLIC = "0.37.0-beta.1"
BETA = "0.42.0-beta.1"
PINS = {
    PUBLIC: read(ROOT / "tests/sdk/baseline.json")["assets"][f"csharpx-sdk-{PUBLIC}-{WINDOWS}.zip"],
    BETA: "3f65d0b95ab193ccda6ab1c6e1ac8bbc071fee932cb01a8563461c52e3b9fcee",
}
CONTROL = "345729d56dae1ed51b44c3b73cae6020f18134bb"
ARMS = {"A": ("control", PUBLIC), "B": ("control", BETA),
        "C": ("current", PUBLIC), "D": ("current", BETA)}
# A balanced Latin square. Each arm visits each position once per four
# blocks, and each directed pair of consecutive arms appears once.
ORDERS = ("ABDC", "BCAD", "CDBA", "DACB") * 3
CASES = {8: (32, 1024), 32: (64, 3072)}


def inputs(previous, candidate, control):
    sdks = {}
    for folder, version in ((previous, PUBLIC), (candidate, BETA)):
        package = identity(folder, WINDOWS, version)
        require(package["sha256"] == PINS[version], f"Unrecognized SDK for {version}")
        sdks[version] = package
    apps = {key: {name: digest(p) for name, p in crud.files(root).items()}
            for key, root in (("control", control), ("current", ROOT))}
    require(apps["control"] != apps["current"] and set(apps["control"]) == set(apps["current"]),
            "Expected two StoreApi variants")
    crud.check_routes({k: {"sources_sha256": v} for k, v in apps.items()})
    return dict(sdks=sdks, sources=apps, control=CONTROL, beta_ci=52170594674,
                driver=digest(Path(__file__)), schema=1, arms={k: list(v) for k, v in ARMS.items()})


def collect(packages, control, work):
    binaries = {}
    for key, (app, version) in ARMS.items():
        path, info = crud.build(packages[version].compiler, control if app=="control" else ROOT, work/key)
        binaries[key] = path
        require(digest(path) == info["binary_sha256"], "Build output changed")
    result = dict(platform=platform.platform(), python=platform.python_version(),
                  binaries={arm: digest(exe) for arm, exe in binaries.items()},
                  placement=crud.backend_soak.database_location(None), series={})
    for clients, (slots, records) in CASES.items():
        plan = crud.settings(clients, 4, slots, records, len(ORDERS), 0, True, False)
        args = argparse.Namespace(clients=clients, slots=slots, workers=4,
                                  sqlite_tail=True, passive_checkpoint=False)
        rows, warm = crud.bench.records(records), crud.bench.records(2*clients)
        blocks = []
        with ThreadPoolExecutor(clients) as pool:
            for index, order in enumerate(ORDERS):
                block = []
                for arm in order:
                    db = work / f"{clients}-{index}-{arm}.db"
                    sample = crud.measure(pool, binaries[arm], db, rows, warm, args, arm, work)
                    block.append(dict(arm=arm, elapsed_ns=sample["elapsed_ns"],
                                      latency_ns=sample["latency_ns"], trace=sample["sqlite_tail"]["raw"]))
                blocks.append(block)
                print(clients, "clients, block", index+1, order, flush=True)
        result["series"][str(clients)] = dict(plan=plan, blocks=blocks)
    for arm, exe in binaries.items():
        require(result["binaries"][arm] == digest(exe), "Changed application binary")
    return result


def metric(sample, method):
    return sample["writes"] if method == "writes" else sample["methods"]["GET"]


def contrasts(samples):
    pooled = {arm: crud.tails({v: [ns for s in seq for ns in s["latency_ns"][v]]
                                for v in crud.VERBS}) for arm, seq in samples.items()}
    result = {}
    for pair in ("AB", "CD", "AC", "BD"):
        left, right = pair
        values = {}
        for method in ("GET", "writes"):
            for key in ("p99_ms", "p999_ms"):
                before, after = (metric(pooled[a], method)[key] for a in pair)
                changes = [round(metric(y, method)[key] - metric(x, method)[key], 6)
                           for x, y in zip(samples[left], samples[right], strict=True)]
                change = 100*(after-before)/before
                values[method+"_"+key] = dict(before_ms=before, after_ms=after,
                    change_percent=change, over_ten_percent=change>10, paired_ms=changes,
                    median_ms=median(changes), interval=crud.median_interval(changes),
                    lower_rounds=sum(d < 0 for d in changes))
        result[pair] = values
    return dict(pooled=pooled, contrasts=result)


def replay(raw, windows=True):
    require(not windows or raw["platform"].startswith("Windows-"), "Unexpected platform")
    require(crud.backend_soak.valid_database_location(raw["placement"])
            and not raw["placement"]["custom"], "Wrong location")
    require(set(raw["binaries"]) == set(ARMS)
            and all(re.fullmatch("[0-9a-f]{64}", s) for s in raw["binaries"].values()), "Missing binaries")
    require(set(raw["series"]) == {str(k) for k in CASES}, "Wrong client groups")
    result, seen, end = {}, set(), 0
    for clients, (slots, records) in CASES.items():
        group = raw["series"][str(clients)]
        require(group["plan"] == crud.settings(clients, 4, slots, records, len(ORDERS), 0, True, False),
                "Unexpected settings")
        samples = {arm: [] for arm in ARMS}
        for block, order in zip(group["blocks"], ORDERS, strict=True):
            require([s["arm"] for s in block] == list(order), "Wrong block order")
            for row in block:
                trace = row["trace"]
                require(trace["warmup_ns"][0] > end, "Samples overlap or run out of order")
                end = trace["start_ns"] + row["elapsed_ns"]
                values = row["latency_ns"]
                signature = tuple(ns for v in crud.VERBS for ns in values[v])
                require(signature not in seen, "Duplicated timing sequence")
                seen.add(signature)
                sample = crud.sample(values, row["elapsed_ns"], clients, records, trace)
                samples[row["arm"]].append(sample)
        result[str(clients)] = contrasts(samples)
    return result


def verify(report, expected):
    require(report["inputs"] == expected, "Changed input identity")
    stats = replay(report["raw"])
    require(stats == report["stats"], "Recomputed timings differ")
    for clients, data in stats.items():
        for pair, results in data["contrasts"].items():
            row = results["writes_p999_ms"]
            print(f"{clients} clients {pair} write P99.9 {row['before_ms']:.4f} -> "
                  f"{row['after_ms']:.4f} ms ({row['change_percent']:+.2f}%)")
    print("Hosted diagnostic only. CD compares identical current sources across SDKs.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("previous", "candidate", "control"):
        parser.add_argument(key, type=Path)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--verify", type=Path)
    action.add_argument("--out", type=Path)
    args = parser.parse_args()
    expected = inputs(args.previous, args.candidate, args.control)
    if args.verify:
        verify(read(args.verify), expected)
        return
    require(not args.out.exists() and host() == WINDOWS, "Use a fresh output on Windows x64")
    with TemporaryDirectory(prefix="store-sdk-") as folder:
        work = Path(folder).resolve()
        packages = {}
        for version, path in ((PUBLIC, args.previous), (BETA, args.candidate)):
            sdk = expected["sdks"][version]
            packages[version] = unpack_sdk(path/sdk["file"], work/version)
            require(packages[version].identity() == sdk, "Installed compiler differs")
        raw = collect(packages, args.control, work)
        write_json(args.out, dict(inputs=expected, raw=raw, stats=replay(raw)))
        verify(read(args.out), expected)


if __name__ == "__main__":
    main()
