"""Evaluate beta release evidence. Missing, short, failed and mismatched checks block qualification."""

import argparse
from itertools import product
from pathlib import Path
import subprocess
from zipfile import BadZipFile

import first_use
import package_managers as packages
import verify_publisher
from qualify_sdk import checkout
from release_evidence import identity, read, validate_native, validate_recipe
from sdk_artifacts import ROOT, digest, require, write_json

BASELINE = read(ROOT / "tests/sdk/baseline.json")


def compare(report, expected, assets, installation, baseline=BASELINE):
    original = baseline["version"]
    new = expected["version"]
    before = report["previous"]
    after = report["candidate"]
    require(report["schema"] == 1 and all(after[k] == v for k, v in expected.items()),
            "Candidate archive or compiler digest differs")
    old_name = f"csharpx-sdk-{original}-{report['host']}.zip"
    require(before["version"] == original and before["file"] == old_name
            and before["sha256"] == baseline["assets"][old_name], "Expected the pinned previous SDK")
    old_editor = baseline["assets"][f"csharpx-{original.split('-')[0]}.vsix"]
    editor = digest(assets / f"csharpx-{new.split('-')[0]}.vsix")
    if installation:
        key = next(k for k, v in packages.TARGETS.items() if v == report["host"])
        script = "install.ps1" if key == "windows" else "install.sh"
        path = assets / script
        if not path.exists():
            path = assets / "installers" / script
        require(after["script_sha256"] == digest(path) and before["script_sha256"] == baseline["assets"][script]
                and after["wheel_sha256"] == digest(assets / packages.wheel_name(key, new))
                and before["wheel_sha256"] == baseline["assets"][packages.wheel_name(key, original)]
                and after["vsix_sha256"] == editor and before["vsix_sha256"] == old_editor,
                "Selected distribution differs from tested installer, editor or wheel")
        require(all(report[k] is True for k in ("native", "pip", "removed", "verified")),
                "Incomplete install cycle")
        return
    require(report["editors"] == {original: old_editor, new: editor},
            "Tested editor bytes differ")
    pairs = {(r["compiler"], r["editor"]) for r in report["lsp"]}
    require(len(report["lsp"]) == 4 and pairs == set(product([original, new], repeat=2)),
            "Missing editor/compiler pairing")
    old, current = (report["replays"][v] for v in (original, new))
    require(old["header"] and old["header"] == current["header"]
            and old["lock_sha256"] == current["lock_sha256"], "C header or lock changed")
    contract = read(ROOT / "tests/sdk/contract.json")
    for replay in (old, current):
        require(replay["diagnostics"] == sorted(contract["diagnostics"])
                and replay["commands"] == sorted(contract["commands"]), "Incomplete CLI contract")
        for name in ("FrameInspector", "StoreApi", "OrdersApi"):
            cache = replay["cache"][name]
            require(not cache["uncached"] and set(cache["cold"]) <= {"parse"}
                    and {"frontend", "link"} <= set(cache["warm"]), f"Invalid cache replay for {name}")
    for mode in ("cold", "warm", "uncached"):
        require(f"Unchanged previous sources passed rollback in {mode} mode." in report["rollback"],
                f"Missing {mode} service rollback")


def decide(summary, source):
    """Keep local measurements, but only promote runs of one clean revision."""
    runs = [item for item in summary["observations"] if item["kind"] == "native"]
    revision = source["revision"]
    matched = (bool(runs) and bool(revision) and source["dirty"] is False
               and all(item["dirty"] is False and item["revision"] == revision for item in runs))
    summary["source"] = dict(source, verified=matched)
    summary["qualified"] = matched and not summary["errors"] and all(
        state == "pass" for state in summary["gates"].values())


def assess(args):
    sdk = packages.version()
    targets = list(packages.TARGETS.values())
    linux = packages.TARGETS["linux"]
    required = {f"{t}/{name}" for t in targets for name in ("http", "tasks", "backend", "upgrade", "install")}
    required.update((f"{linux}/orders", "editor_install", "publisher", "public_downloads", "first_use"))
    gates = {name: "missing" for name in sorted(required)}
    result = dict(schema=1, version=sdk, qualified=False, gates=gates, observations=[], errors=[])
    known = {}

    def expected(target):
        if target not in known:
            known[target] = identity(args.assets, target, sdk)
        return known[target]

    def record(kind, path):
        report_path = path / "report.json" if kind == "native" else path
        report = read(report_path)
        target = report["host"]
        require(target in targets, "Unknown release host")
        archive = expected(target)
        item = dict(source=path.name, host=target, kind=kind, sha256=archive["sha256"],
                    report_sha256=digest(report_path))
        if kind == "native":
            checks = validate_native(path, report, archive)
            validate_recipe(report, checks)
            item.update(checks=checks, revision=report["revision"], dirty=report["dirty"])
            for name, facts in checks.items():
                key = f"{target}/{name}"
                if key in gates and gates[key] != "pass":
                    gates[key] = "pass" if facts["qualified"] else "short"
        else:
            compare(report, archive, args.assets, kind == "install")
            gates[f"{target}/{kind}"] = "pass"
            if kind == "install" and report["vscode"] is True:
                gates["editor_install"] = "pass"
        result["observations"].append(item)

    def attempt(label, callback):
        try:
            callback()
        except (OSError, KeyError, TypeError, ValueError, IndexError, BadZipFile, StopIteration,
                subprocess.SubprocessError) as error:
            result["errors"].append({"check": label, "reason": str(error)})
            if label in gates:
                gates[label] = "failed"

    for kind in ("native", "upgrade", "install"):
        for path in getattr(args, kind):
            attempt(f"{kind}/{path.name}", lambda: record(kind, path))

    # A shell can sort "macos-26-intel/upgrade.json" before
    # "macos-26/upgrade.json" even when it lists the host directories
    # in the opposite order. The same evidence must yield one report.
    result["observations"].sort(key=lambda row: (row["host"], row["kind"], row["report_sha256"], row["source"]))

    def publisher():
        result["signature"] = verify_publisher.verify(args.assets, args.public_key, args.key_sha256, sdk)
        gates["publisher"] = "pass"

    def channels():
        require("signature" in result, "Authenticate the release before comparing downloads")
        result["public"] = verify_publisher.public_channels(result["signature"])
        gates["public_downloads"] = "pass"

    def trials():
        rows = read(args.trials)
        pins = {target: expected(target)["sha256"] for target in targets}
        editor = digest(args.assets / f"csharpx-{sdk.split('-')[0]}.vsix")
        result["trials"] = first_use.score(rows, sdk, pins, editor)
        require(result["trials"]["site_commit"] == checkout()["revision"],
                "First-use trials refer to a different site revision")
        gates["first_use"] = "pass" if result["trials"]["verified"] else "failed"

    if args.public_key:
        attempt("publisher", publisher)
    if args.public:
        attempt("public_downloads", channels)
    if args.trials:
        attempt("first_use", trials)
    attempt("source", lambda: decide(result, checkout()))
    return result


def ci_verified(summary, seconds, linux_orders=8):
    """Require the per-run workload on all hosts. This cannot qualify the release."""
    if summary["errors"] or summary.get("source", {}).get("verified") is not True:
        return False
    for target in packages.TARGETS.values():
        if not all(summary["gates"][f"{target}/{name}"] == "pass"
                   for name in ("http", "upgrade", "install")):
            return False
        runs = [item["checks"] for item in summary["observations"]
                if item["host"] == target and item["kind"] == "native"]
        if not all(any(checks.get(name, {}).get("seconds_per_mode", 0) >= seconds for checks in runs)
                   for name in ("tasks", "backend")):
            return False
        waves = linux_orders if target == packages.TARGETS["linux"] else 8
        if not any(checks.get("orders", {}).get("waves", 0) >= waves for checks in runs):
            return False
    return True


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("assets", type=Path, help="Staged SDKs, installers, VSIX, wheels and signed manifest")
    for kind in ("native", "upgrade", "install"):
        parser.add_argument("--" + kind, nargs="+", default=[], type=Path,
                            help="Qualification directories" if kind == "native" else "JSON reports vs the public beta")
    parser.add_argument("--public-key", type=Path, help="Independently obtained publisher PEM file")
    parser.add_argument("--key-sha256", help="Expected SHA-256 of the public PEM")
    parser.add_argument("--public", action="store_true", help="Verify live downloads and tap after publication")
    parser.add_argument("--trials", type=Path, help="Private, completed first-use worksheet")
    parser.add_argument("--ci-seconds", type=int, choices=(10, 120, 1800),
                        help="Exit on CI workload coverage only. Does not change release qualification.")
    parser.add_argument("--ci-linux-orders", type=int, choices=(8, 3600),
                        help="Minimum Linux order waves for a CI run. Defaults to 8.")
    parser.add_argument("--output", required=True, type=Path)
    options = parser.parse_args()
    if options.ci_linux_orders and not options.ci_seconds:
        parser.error("--ci-linux-orders requires --ci-seconds")
    if bool(options.public_key) != bool(options.key_sha256):
        parser.error("Supply both the publisher public key and its trusted SHA-256")
    if options.output.exists() or options.output.resolve().is_relative_to(options.assets.resolve()):
        parser.error("Choose a new report path outside the asset directory")
    summary = assess(options)
    if options.ci_seconds:
        summary["ci_verified"] = ci_verified(summary, options.ci_seconds, options.ci_linux_orders or 8)
    write_json(options.output, summary)
    for check, state in summary["gates"].items():
        print(f"{state:>8}  {check}")
    if not summary.get("source", {}).get("verified"):
        print("Release requires native reports from the same clean revision as this checkout.")
    for problem in summary["errors"]:
        print(f"{problem['check']}: {problem['reason']}")
    if options.ci_seconds:
        print(f"CI workload verified={summary['ci_verified']}, beta qualified={summary['qualified']}")
        raise SystemExit(0 if summary["ci_verified"] else 1)
    raise SystemExit(0 if summary["qualified"] else 1)
