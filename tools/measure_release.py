"""Measure the five website workloads with the exact Apple Silicon SDK from a reviewed CI run."""

import argparse
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from zipfile import ZipFile, ZipInfo

from check_release import BASELINE
from package_managers import TARGETS, version
from qualify_sdk import checkout
import rc_metadata
from release_evidence import read
from replay_rc import preview
from sdk_artifacts import ROOT, digest, host, require, unpack_sdk, write_json
from site_release import REPORTS, extract_reports, report_name
from metrics import benchmarks


def workloads(compiler, baseline):
    common = ["--compiler", compiler]
    return {
        "log-ab": ["log_ab.py", *common],
        "macos-arm64": ["workload.py", "--csxx", compiler],
        "store": ["store_api.py", *common, "--clients", "64", "--slots", "128", "--records", "256"],
        "store-small": ["store_api.py", *common, "--clients", "8", "--slots", "32", "--records", "128"],
        "task-gc": ["task_gc.py", *common, "--baseline", baseline],
    }


def validate_logs(blocks, logs, compiler):
    info = logs["input"]
    require(blocks["verified"] is True and info == blocks["input"] and info["rows"] == 100000
            and all(b["compiler_sha256"] == compiler for b in blocks["builds"].values()),
            "Unexpected log workload, input or compiler")
    for key in ("eager", "original", "block", "copy", "repeat"):
        runs = [s for s in blocks["samples"] if s["variant"] == key and s["phase"] == "measured"]
        require(sorted(r["round"] for r in runs) == list(range(1, blocks["rounds"] + 1))
                and all(r["verified"] is True and r["exit_code"] == 0
                        and r["output_sha256"] == info["sorted_output_sha256"] for r in runs),
                f"Incomplete log samples for {key}")
        elapsed = [r["elapsed_ns"] for r in runs]
        result = blocks["medians"][key]
        require(result["elapsed_ms"] == median(elapsed) / 1e6
                and result["rows_per_second"] == median(info["rows"] * 1e9 / t for t in elapsed)
                and result["peak_rss_bytes"] == median(r["peak_rss_bytes"] for r in runs),
                f"Inconsistent log samples for {key}")
    for program in ("CSharpX", "Rust", "NativeAOT"):
        runs = [s for s in logs["samples"] if s["program"] == program and s["phase"] == "measured"]
        full = [s for s in runs if s["mode"] == "workload"]
        seconds = [s["elapsed_ns"] / 1e9 for s in full]
        values = logs["summary"][program]
        require(values["workload_ms"]["median"] == median(s * 1000 for s in seconds)
                and values["empty_ms"]["median"] == median(s["elapsed_ns"] / 1e6 for s in runs if s["mode"] == "empty")
                and values["rows_per_second"]["median"] == median(info["rows"] / s for s in seconds)
                and values["peak_rss_bytes"]["median"] == median(r["peak_rss_bytes"] for r in full),
                f"Inconsistent process measurements for {program}")


def collect(folder, current, previous, env):
    folder.mkdir()
    reports = {}
    commands = workloads(current.compiler, previous.compiler)
    require(commands.keys() == {slug for slug, _, _ in REPORTS}, "Website workload list changed")
    for slug, (script, *arguments) in commands.items():
        path = folder / report_name(slug, current.version)
        print(f"Measuring {slug}", flush=True)
        subprocess.run([sys.executable, "-B", ROOT / "benchmarks" / script, *arguments, "--output", path],
                       cwd=ROOT, env=env, timeout=1200, check=True)
        reports[slug] = read(path)
    validate_logs(reports["log-ab"], reports["macos-arm64"], digest(current.compiler))
    require(reports["task-gc"]["versions"]["baseline"] == f"csxx {previous.version}",
            "Wrong baseline for task measurements")


def bundle(folder, out, source):
    sdk = source["version"]
    names = [report_name(slug, sdk) for slug, _, _ in REPORTS]
    require({p.name for p in folder.iterdir()} == set(names), "Unexpected report directory contents")
    source["reports_sha256"] = {name: digest(folder / name) for name in names}
    write_json(folder / "source.json", source)
    files = {}
    benchmarks(folder, files, source["commit"], sdk)
    require(set(files) == {f"benchmarks/{name}" for name in names}, "Incomplete site measurements")
    for path in folder.iterdir():
        raw = path.read_text(encoding="utf-8")
        require(all(value not in raw for value in (str(Path.home()), str(ROOT), "/Users/", "/private/tmp/")),
                f"Review private paths in {path.name} before distribution")
    path = out / f"csharpx-measurements-{sdk}.zip"
    with ZipFile(path, "x") as archive:
        for name in ["source.json", *names]:
            entry = ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, (folder / name).read_bytes())
    with TemporaryDirectory() as temp:
        extracted = Path(temp) / "checked"
        extract_reports(path, extracted, digest(path), source["commit"], sdk)
        require(all((extracted / name).read_bytes() == (folder / name).read_bytes()
                    for name in ["source.json", *names]), "Website extraction changed the reports")
    print(f"Checked {path.name} SHA-256 {digest(path)}")


def measure(args):
    source = checkout()
    require(source["dirty"] is False and host() == TARGETS["mac_arm"],
            "Use a clean checkout and a native Apple Silicon host for this workload set")
    sdk = version()
    metadata = rc_metadata.verify() if args.rehearsal else None
    assets, _, review = preview(args.review, source["revision"], sdk,
                                metadata["branch"] if metadata else "main", metadata)
    old_name = f"csharpx-sdk-{BASELINE['version']}-{host()}.zip"
    old = args.baseline / old_name
    require(digest(old) == BASELINE["assets"][old_name], "Incorrect public baseline archive")
    out = args.out.resolve()
    out.mkdir(parents=True)
    with TemporaryDirectory(prefix="cx-measure-") as tmp:
        root = Path(tmp)
        current = unpack_sdk(assets / f"csharpx-sdk-{sdk}-{host()}.zip", root / "current")
        previous = unpack_sdk(old, root / "baseline")
        ids = dict(candidate=current.identity(), baseline=previous.identity())
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith("CSXX_")}
        env["CSXX_CACHE_DIR"] = str(root / "cache")
        collect(out / "reports", current, previous, env)
        require(current.identity() == ids["candidate"] and previous.identity() == ids["baseline"]
                and checkout() == source, "Build inputs changed during measurement")
        record = dict(commit=source["revision"], version=sdk, platform=platform.platform(),
                      run=review["run"], manifest_sha256=review["manifest_sha256"], **ids)
        bundle(out / "reports", out, record)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("review", type=Path, help="Verified CI directory containing review.json")
    parser.add_argument("baseline", type=Path, help="Directory with the pinned public SDK archive")
    parser.add_argument("--out", type=Path, required=True, help="New folder for the reports and ZIP")
    parser.add_argument("--rehearsal", action="store_true", help="Use the version-only RC rehearsal branch")
    measure(parser.parse_args())
