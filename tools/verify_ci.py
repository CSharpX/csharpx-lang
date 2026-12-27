"""Verify a completed CI run and reconstruct the release report without executing downloads."""

import argparse
from contextlib import nullcontext
from itertools import product
import json
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import sleep

import check_release
import rc_metadata
from package_managers import REPOSITORY, TARGETS, sdk_name, version, wheel_name
from prepare_release import verify_sdk
from qualify_sdk import checkout
from release_evidence import read
from sdk_artifacts import digest, extract, require, write_json
from verify_publisher import MANIFEST, checksums

REPO = REPOSITORY.removeprefix("https://github.com/")
RUNNERS = {"ubuntu-24.04": "linux", "windows-2025": "windows",
           "macos-26": "mac_arm", "macos-26-intel": "mac_intel"}
GROUPS = ("native", "upgrade")


def _transfer_error(result):
    # gh may include a temporary signed redirect URL in stderr. Keep only
    # a status code or a known transport error in logs.
    message = result.stderr.lower()
    status = re.search(rb"\bhttp (\d{3})\b", message)
    if status:
        code = int(status[1])
        return code in (500, 502, 503, 504), f"HTTP {code}"
    transient = (b"tls handshake timeout", b"i/o timeout", b"connection reset by peer",
                 b"unexpected eof", b"context deadline exceeded")
    if any(s in message for s in transient):
        return True, "interrupted transfer"
    return False, f"gh exited with status {result.returncode}"


def _github_get(path, *, archive=None):
    """Retry transient read failures. Validate the resulting bytes only once."""
    command = ["gh", "api", f"repos/{REPO}/actions/{path}"]
    for attempt in range(1, 4):
        # Only a fresh private scratch path is passed here. A partial response
        # must never be concatenated with, or survive, the next download.
        with (archive.open("wb") if archive is not None else nullcontext(subprocess.PIPE)) as output:
            try:
                result = subprocess.run(command, stdout=output, stderr=subprocess.PIPE,
                                        timeout=300 if archive is not None else 60)
            except subprocess.TimeoutExpired:
                retry, reason = True, "request timed out"
            else:
                if result.returncode == 0:
                    return result.stdout
                retry, reason = _transfer_error(result)
        if not retry or attempt == 3:
            raise RuntimeError(f"GitHub Actions GET {path} failed on attempt {attempt} ({reason})")
        print(f"Retrying GitHub Actions GET {path} ({reason})", file=sys.stderr, flush=True)
        sleep(attempt)


def api(path):
    return json.loads(_github_get(path))


def select(run, entries, run_id, revision, branch="main", *, transition=False):
    workflow = "rc-rehearsal.yml" if transition else "ci.yml"
    if transition:
        require(branch.startswith("ci/rehearse-1.0.0-rc."), "Expected an RC rehearsal branch")
    require(run["id"] == run_id and run["head_sha"] == revision
            and run["head_branch"] == branch and run["path"] == f".github/workflows/{workflow}"
            and run["repository"]["full_name"] == run["head_repository"]["full_name"] == REPO
            and (run["event"] == "workflow_dispatch" or (branch == "main" and run["event"] == "push"))
            and run["status"] == "completed" and run["conclusion"] == "success",
            f"Expected successful {workflow} on {branch} for the current commit")
    if transition:
        expected = {f"transition-{runner}" for runner in RUNNERS}
    else:
        expected = {"preview-release", "beta-evidence", "proof-evidence"}
        expected.update(f"{group}-{runner}" for group in GROUPS for runner in RUNNERS)
    chosen = {}
    for artifact in entries:
        name = artifact["name"]
        if name not in expected:
            continue
        source = artifact["workflow_run"]
        require(source["id"] == run_id and source["head_sha"] == revision
                and source["repository_id"] == source["head_repository_id"] == run["repository"]["id"]
                and source["head_branch"] == branch, f"Wrong run or source for {name}")
        require(name not in chosen and artifact["expired"] is False, f"Duplicate or expired {name}")
        chosen[name] = {key: artifact[key] for key in ("id", "digest", "size_in_bytes")}
    require(chosen.keys() == expected, f"Missing CI artifacts: {sorted(expected - chosen.keys())}")
    return chosen


def download(path, entry):
    with TemporaryDirectory(dir=path.parent) as temp:
        archive = Path(temp) / "artifact.zip"
        _github_get(f"artifacts/{entry['id']}/zip", archive=archive)
        require(archive.stat().st_size == entry["size_in_bytes"]
                and "sha256:" + digest(archive) == entry["digest"], f"Changed CI archive {path.name}")
        extract(archive, path)


def verify_assets(folder):
    manifest = folder / MANIFEST
    hashes = checksums(manifest.read_bytes(), version())
    require({p.name for p in folder.iterdir()} == {*hashes, MANIFEST}, "Unexpected preview contents")
    for name, expected in hashes.items():
        require(digest(folder / name) == expected, f"Changed preview file {name}")
    for key, triple in TARGETS.items():
        verify_sdk(folder / f"csharpx-sdk-{version()}-{triple}.zip", key)
    return digest(manifest)


def verify_proofs(folder):
    """Check the three sets of evidence produced by the formal job."""
    for name in ("arithmetic", "store", "dispatch"):
        proof = folder / name
        record = read(proof / "report.json")
        require(record["schema"] == 1 and record["compiler"] == version()
                and record["verified"] is True and record["lean"] is True,
                f"Missing verified proof for {name}")
        files = {"Proof.lean": "lean_sha256"}
        if name != "arithmetic":
            files["functions.ll"] = "llvm_functions_sha256"
        if name == "dispatch":
            require(record["entry_result_bits"] == 42 and record["whole"] is True
                    and record["elf"] is True, "Unexpected closed program result")
            files.update({"Whole.lean": "whole_lean_sha256", "program.elf": "elf_sha256"})
        for file, field in files.items():
            require(digest(proof / file) == record[field], f"Changed proof file {name}/{file}")


def verify_bundles(bundles, upgrade):
    producers = [upgrade["previous"], upgrade["candidate"]]
    require(bundles["schema"] == 1 and bundles["host"] == upgrade["host"]
            and bundles["candidate"] == producers[1] and bundles["producers"] == producers,
            "Bundle and upgrade SDKs differ")
    expected = set(product([s["version"] for s in producers], ("Debug", "Release")))
    outputs = [dict(consumer_symbols=flag, mode=mode, output=["37", "1" if flag else "0"])
               for flag in ("APP_ONLY", "") for mode in ("first", "repeat", "uncached")]
    for row in bundles["fixtures"]:
        key = row["producer"], row["profile"]
        require(key in expected and row["runs"] == outputs, f"Inconsistent bundle results for {key}")
        expected.remove(key)
    require(not expected, f"Missing bundle coverage: {sorted(expected)}")


def verify_windows_rebuild(directory, install):
    """Bind the second checkout to the compiler, SDK and wheel actually installed."""
    candidate = install["candidate"]
    entries = [("target/release/csxx.exe", "compiler_sha256"),
               ("target/sdk/" + sdk_name("windows"), "sha256"),
               ("target/sdk/" + wheel_name("windows", version()), "wheel_sha256")]
    expected = [f"{candidate[field]} *{path}" for path, field in entries]
    receipt = (directory / "windows-rebuild.sha256").read_text(encoding="ascii").splitlines()
    require(receipt == expected, "Windows rebuild differs from the installed distribution")


def assess(folder, seconds, linux_orders):
    assets = folder / "preview-release"
    native, upgrade, install = [], [], []
    for runner, platform in sorted(RUNNERS.items()):
        directory = folder / f"upgrade-{runner}"
        current = folder / f"native-{runner}"
        for name in [current / "report.json", directory / "upgrade.json", directory / "install.json"]:
            require(read(name)["host"] == TARGETS[platform], f"Unexpected host in {name}")
        verify_bundles(read(directory / "bundles.json"), read(directory / "upgrade.json"))
        if platform == "windows":
            verify_windows_rebuild(directory, read(directory / "install.json"))
        native.append(current)
        upgrade.append(directory / "upgrade.json")
        install.append(directory / "install.json")
    args = argparse.Namespace(assets=assets, native=native, upgrade=upgrade, install=install,
                              public_key=None, public=False, trials=None)
    result = check_release.assess(args)
    require(not result["errors"], f"Invalid evidence: {result['errors']}")
    require(result["source"]["verified"], "Native reports must match one clean checkout")
    result["ci_verified"] = check_release.ci_verified(result, seconds, linux_orders)
    require(result["ci_verified"],
            f"Missing CI checks for {seconds} seconds per mode or {linux_orders} Linux order waves")
    uploaded = read(folder / "beta-evidence/beta-evidence.json")
    require(json.dumps(uploaded, sort_keys=True) == json.dumps(result, sort_keys=True),
            "Uploaded decision differs from the recomputed evidence")
    return result


def fetch(run_id, revision, branch, folder, *, transition=False):
    require(not folder.exists(), "Use a fresh output directory")
    run = api(f"runs/{run_id}")
    response = api(f"runs/{run_id}/artifacts?per_page=100")
    require(response["total_count"] == len(response["artifacts"]), "Incomplete artifact listing")
    artifacts = select(run, response["artifacts"], run_id, revision, branch, transition=transition)
    folder.mkdir(parents=True)
    for name, entry in sorted(artifacts.items()):
        print(f"Checking {name}", flush=True)
        download(folder / name, entry)
    return run, artifacts


def verify(run_id, seconds, linux_orders, folder, rehearsal=False):
    source = checkout()
    require(source["revision"] and source["dirty"] is False, "Run from a clean checkout")
    metadata = rc_metadata.verify() if rehearsal else None
    branch = metadata["branch"] if metadata else "main"
    run, artifacts = fetch(run_id, source["revision"], branch, folder)
    manifest = verify_assets(folder / "preview-release")
    verify_proofs(folder / "proof-evidence")
    summary = assess(folder, seconds, linux_orders)
    require(checkout() == source, "Checkout changed during the review")
    write_json(folder / "review.json", dict(schema=1, version=version(), revision=source["revision"],
               run=run_id, attempt=run["run_attempt"], url=run["html_url"], event=run["event"],
               minimum_seconds_per_mode=seconds, minimum_linux_orders=linux_orders,
               artifacts=artifacts, manifest_sha256=manifest,
               branch=branch, rehearsal=metadata, decision=summary))
    print(f"Verified CI for {source['revision']}. Release qualified: {summary['qualified']}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", required=True, type=int, help="Completed CI run ID")
    parser.add_argument("--rehearsal", action="store_true",
                        help="Require a version-only RC rehearsal branch instead of main")
    parser.add_argument("--seconds", type=int, choices=(10, 120, 1800), default=1800,
                        help="Minimum workload per mode")
    parser.add_argument("--linux-orders", type=int, choices=(8, 3600), default=8,
                        help="Minimum Linux order waves on the same run")
    parser.add_argument("--out", required=True, type=Path)
    options = parser.parse_args()
    verify(options.run, options.seconds, options.linux_orders, options.out, options.rehearsal)
