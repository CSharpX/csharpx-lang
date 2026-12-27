"""Validate the measured outcomes in one qualification directory before counting a gate."""

import hashlib
import json
from pathlib import Path
from statistics import median
from zipfile import ZipFile

from package_managers import TARGETS
from sdk_artifacts import ROOT, digest, require, verify_architecture

MIB = 1024 * 1024
SOAK = 1800
DAY = 86400
FILES = {
    "http": ("http.json",),
    "tasks": ("tasks.json",),
    "backend": ("backend.json", "backend-status.json"),
    "orders": ("orders/status.json", "orders/samples.json", "orders/gc.json"),
}
DRIVERS = {
    "http": "tools/verify_transfers.py",
    "tasks": "tools/verify_soak.py",
    "backend": "benchmarks/backend_soak.py",
    "orders": "benchmarks/orders_soak.py",
}


def read(path):
    def invalid(value):
        raise ValueError(f"Nonfinite measurement: {value}")
    return json.loads(Path(path).read_bytes(), parse_constant=invalid)


def identity(folder, target, sdk):
    require(target in TARGETS.values(), "Unknown native platform")
    name = f"csharpx-sdk-{sdk}-{target}.zip"
    archive = folder / name
    exe = "csxx.exe" if target == TARGETS["windows"] else "csxx"
    with ZipFile(archive) as package:
        compiler = package.read(f"{archive.stem}/bin/{exe}")
    verify_architecture(compiler, target)
    return dict(file=name, version=sdk, sha256=digest(archive),
                compiler_sha256=hashlib.sha256(compiler).hexdigest())


def tasks(data):
    runs = data["runs"]
    require(len(runs) == 2 and data["seconds"] >= 4, "Missing task modes")
    for run, count in zip(runs, (1, 4)):
        require(run["workers"] == count and run["stress"] is (count == 4), "Wrong worker or GC mode")
        require(run["seconds"] >= data["seconds"] and run["windows"] * 4 == run["rounds"] > 0
                and run["main_collections"] > 0 and run["reclaimed_bytes"] > 0, "Incomplete task run")
        require(run["samples"] >= 3 and 0 < run["peak_bytes"] <= 256 * MIB
                and 0 <= run["growth_bytes"] <= 32 * MIB, "Task memory limit exceeded")
    return dict(seconds_per_mode=data["seconds"], rounds=sum(r["rounds"] for r in runs),
                peak_bytes=max(r["peak_bytes"] for r in runs), qualified=data["seconds"] >= SOAK)


def resources(memory, samples):
    require(len(samples) >= 4 and samples[-1]["phase"] == "idle", "Missing idle sample")
    for key, limit in (("rss_bytes", 24 * MIB), ("handles", 32)):
        values = [s[key] for s in samples]
        active = [s[key] for s in samples if s["phase"] in ("warm", "load")]
        require(len(active) >= 4, "Missing steady-state samples")
        highest = max(median(active[i:i + 3]) for i in range(len(active) - 2))
        growth = max(highest, values[-1]) - median(active[:3])
        require(0 < min(values) and max(values) == memory[key]["peak"]
                and median(active[:3]) == memory[key]["baseline"] and values[-1] == memory[key]["idle"]
                and 0 <= growth == memory[key]["max_growth"] <= limit, f"Invalid {key} budget")
    require(memory["rss_bytes"]["peak"] <= 128 * MIB, "Service RSS limit exceeded")


def backend(data, status):
    config = data["settings"]
    require(status["state"] == "verified" and status["phase"] == "complete", "Backend incomplete")
    require(config["summary"] is True and config["sqlite_tail"] is True and config["workers"] == 4
            and config["clients"] == 8 and config["waves_per_second"] == 10,
            "Unexpected StoreApi load settings")
    runs = data["runs"]
    require(len(runs) == 4 and {(r["mode"], r["workload"]) for r in runs} ==
            {(m, w) for m in ("normal", "stress") for w in ("summary", "load")}, "Missing backend modes")
    seconds = config["seconds"]
    peaks = []
    checked = 0
    for run in runs:
        require(run["sqlite"]["integrity"] == "ok" and run["gc_stats"]["collections"] > 0,
                "Missing SQLite integrity or GC check")
        if run["workload"] == "summary":
            require(run["gc_summary"]["totals"]["collections"] > 0, "Missing backend GC summary")
            continue
        require(run["restart"]["drained_requests"] == 2, "Missing SQLite restart check")
        resources(run["memory"], run["samples"])
        waves = (seconds + config["warmup_seconds"]) * config["waves_per_second"]
        load = run["load"]
        require(load["seconds"] >= seconds and load["requests"] == 66 * seconds * 10
                and run["drained_requests"] == 66 * waves + 2, "Incomplete StoreApi traffic")
        require(run["sqlite"]["sequence"] == 1 + 8 * waves
                and run["sqlite"]["survivor"]["revision"] == 1 + waves,
                "Recovered SQLite writes disagree with completed waves")
        # Disk stats are taken on every wave. Only a subset of waves is
        # retained with the slower process memory/handle samples.
        disk = run["disk"]["wal_bytes"]
        wal = disk["peak"]
        require(0 < wal <= 32 * MIB and wal >= max(s["wal_bytes"] for s in run["samples"])
                and disk["initial"] + disk["max_growth"] == wal,
                "Invalid sampled WAL peak")
        peaks.append(wal)
        checked += load["requests"]
    return dict(seconds_per_mode=seconds, timed_responses=checked, wal_peak_bytes=max(peaks),
                qualified=seconds >= SOAK)


def orders(data, samples, gc, target):
    waves = data["target_seconds"]
    require(data["state"] == "verified" and data["phase"] == "complete" and data["restart_verified"] is True
            and data["load_seconds"] >= waves >= 4 and data["completed_waves"] == data["orders_checked"] == waves,
            "Incomplete OrdersApi run or restart")
    require(data["checked_requests"] == data["target_requests"] == 17 * waves
            and data["logged_responses"] == 17 * waves + 3, "Unexpected order traffic or log count")
    require(data["sql_audit"] == {"available": 64, "cancelled": waves, "quantity": 4},
            "OrdersApi SQL audit mismatch")
    require(data["gc_collections"] == gc["totals"]["collections"] > 0, "Missing OrdersApi collections")
    resources(data["memory"], samples)
    require(all(1 <= s["sessions"] <= 8 for s in samples), "Database session limit exceeded")
    return dict(waves=waves, seconds=data["load_seconds"], responses=data["checked_requests"],
                peak_bytes=data["memory"]["rss_bytes"]["peak"],
                qualified=target == TARGETS["linux"] and waves >= DAY)


def http(data):
    require(data["modes"] == ["normal", "stress"] and data["buffered_bytes"] > 8 * MIB
            and data["chunked_upload_bytes"] > 8 * MIB and data["chunked_download_bytes"] >= 20 * MIB
            and data["file_bytes"] >= 18 * MIB and data["disconnects"] >= 16
            and data["overload_slots"] == [1, 2, 4, 8, 16] and data["recovered"] is True,
            "Missing HTTP transfer or overload recovery evidence")
    return dict(qualified=True, disconnects=data["disconnects"], overload_slots=data["overload_slots"])


def validate_recipe(report, checks, root=ROOT):
    """Check run provenance against the same checkout that supplied the drivers."""
    require(report["runner_sha256"] == digest(root / "tools/qualify_sdk.py"),
            "Qualification runner changed since the recorded run")
    for name, facts in checks.items():
        driver = DRIVERS[name]
        record = report["checks"][name]
        require(record["driver_sha256"] == digest(root / driver)
                and record["arguments"][0].replace("\\", "/") == "$CHECKOUT/" + driver,
                f"Different {name} driver")
        if name in ("tasks", "backend"):
            require(report["seconds"] == facts["seconds_per_mode"]
                    and record["seconds"] >= 2 * report["seconds"], f"Inconsistent {name} duration")
        if name == "orders":
            require(report["orders_seconds"] == facts["waves"]
                    and record["seconds"] >= facts["seconds"], "Inconsistent OrdersApi duration")


def validate_native(directory, report, expected):
    target = report["host"]
    machines = {"mac_arm": ("Darwin", "arm64"), "mac_intel": ("Darwin", "x86_64"),
                "linux": ("Linux", "x86_64"), "windows": ("Windows", "amd64")}
    require(any(target == TARGETS[key] and host == (report["os"], report["architecture"].lower())
                for key, host in machines.items()), "Inconsistent native host or CPU")
    require(report["schema"] == 1 and report["verified"] is True and report["state"] == "verified"
            and report["phase"] == "complete" and report["sdk"] == expected,
            "Unverified native run or mismatched SDK")
    if target == TARGETS["linux"]:
        require(report["distribution"] == {"ID": "ubuntu", "VERSION_ID": "24.04"},
                "Ubuntu 24.04 x64 is required")
    require(report["selected"] and len(report["selected"]) == len(report["checks"])
            and set(report["selected"]) == report["checks"].keys(),
            "Inconsistent selection of native checks")
    result = {}
    for name, check in report["checks"].items():
        require(name in FILES and set(FILES[name]) == check["files"].keys(), "Missing report files")
        files = []
        for relative in FILES[name]:
            path = directory / relative
            require(path.resolve().is_relative_to(directory.resolve()) and
                    digest(path) == check["files"][relative], f"Changed evidence file {relative}")
            files.append(read(path))
        data = files[0]
        require(data["schema"] == 1 and data["verified"] is True
                and data["compiler_sha256"] == expected["compiler_sha256"], "Different tested compiler")
        if name == "orders":
            result[name] = orders(*files, target)
        else:
            result[name] = {"tasks": tasks, "backend": backend, "http": http}[name](*files)
    return result
