"""Replay two trusted CI previews on this host or audit the four hosted upgrade reports."""

import argparse
import json
from pathlib import Path
import subprocess
import sys

import check_release
from package_managers import TARGETS, version
from qualify_sdk import checkout
import rc_metadata
from release_evidence import identity, read
from sdk_artifacts import ROOT, digest, host, require, write_json
from verify_ci import RUNNERS, fetch, verify_bundles
from verify_publisher import MANIFEST, checksums


def preview(folder, revision, sdk, branch, metadata=None, *, minimum=None):
    report = read(folder / "review.json")
    require(report["schema"] == 1 and report["version"] == sdk and report["revision"] == revision
            and report["branch"] == branch and report["rehearsal"] == metadata
            and report["decision"]["ci_verified"] is True and not report["decision"]["errors"]
            and report["decision"]["source"] == dict(revision=revision, dirty=False, verified=True),
            f"Unexpected CI review for {sdk}")
    if minimum:
        require(check_release.ci_verified(report["decision"], *minimum),
                f"The reviewed CI workload is too short for {sdk}")
    assets = folder / "preview-release"
    manifest = assets / MANIFEST
    require(digest(manifest) == report["manifest_sha256"], f"Changed manifest for {sdk}")
    hashes = checksums(manifest.read_bytes(), sdk)
    require({p.name for p in assets.iterdir()} == {*hashes, MANIFEST}, "Unexpected preview files")
    for name, expected in hashes.items():
        require(digest(assets / name) == expected, f"Changed {name}")
    return assets, dict(version=sdk, assets=hashes), dict(run=report["run"], revision=revision,
                     manifest_sha256=report["manifest_sha256"], version=sdk)


def pair(previous, candidate):
    metadata = rc_metadata.verify()
    base = preview(previous, metadata["base_revision"], metadata["base_version"], "main", minimum=(120, 8))
    rc = preview(candidate, checkout()["revision"], version(), metadata["branch"], metadata,
                 minimum=(1800, 3600))
    return base, rc


def evidence(base, rc, output, target):
    old, baseline, previous = base
    new, _, candidate = rc
    original = identity(old, target, previous["version"])
    expected = identity(new, target, candidate["version"])
    upgrade, install, bundles = (read(output / f"{name}.json") for name in ("upgrade", "install", "bundles"))
    for report, installation in ((upgrade, False), (install, True)):
        require(report["host"] == target and all(report["previous"][k] == v for k, v in original.items()),
                "Wrong host or starting compiler")
        check_release.compare(report, expected, new, installation, baseline)
    verify_bundles(bundles, upgrade)
    return dict(schema=1, verified=True, host=target, previous=previous, candidate=candidate,
                vscode=install["vscode"], files={n: digest(output / n)
                for n in ("upgrade.json", "install.json", "bundles.json")})


def review(args):
    base, rc = pair(args.previous, args.candidate)
    branch = rc_metadata.branch(rc[2]["version"])
    run, artifacts = fetch(args.review_run, rc[2]["revision"], branch, args.out, transition=True)
    results = {}
    for runner, platform in RUNNERS.items():
        folder = args.out / f"transition-{runner}"
        target = TARGETS[platform]
        expected = evidence(base, rc, folder, target)
        require({p.name for p in folder.iterdir()} == {*expected["files"], "transition.json"},
                f"Unexpected report contents for {runner}")
        require(json.dumps(read(folder / "transition.json"), sort_keys=True) == json.dumps(expected, sort_keys=True),
                f"Recomputed transition differs from the uploaded result for {runner}")
        results[target] = expected
    require(pair(args.previous, args.candidate) == (base, rc), "Inputs changed during the review")
    write_json(args.out / "review.json", dict(schema=1, run=run["id"], attempt=run["run_attempt"],
               branch=branch, url=run["html_url"], previous=base[2], candidate=rc[2],
               artifacts=artifacts, hosts=results, verified=True))
    print(f"Verified {len(results)} upgrade and rollback reports in {args.out}")


def replay(args):
    base, rc = pair(args.previous, args.candidate)
    output = args.out.resolve()
    output.mkdir(parents=True, exist_ok=False)

    def paths(record):
        folder, _, source = record
        sdk = source["version"]
        return (folder / f"csharpx-sdk-{sdk}-{host()}.zip", folder / f"csharpx-{sdk.split('-')[0]}.vsix")

    def run(script, *params):
        subprocess.run([sys.executable, "-B", ROOT / "tools" / script, *params], check=True)

    old, old_editor = paths(base)
    new, new_editor = paths(rc)
    run("verify_upgrade.py", old, new, "--previous-editor", old_editor, "--editor", new_editor,
        "--rollback", "--output", output / "upgrade.json")
    run("verify_bundles.py", new, old, "--output", output / "bundles.json")
    code = ["--code", args.code] if args.code else []
    run("rehearse_install.py", base[0], rc[0], *code, "--output", output / "install.json")
    require(pair(args.previous, args.candidate) == (base, rc), "Inputs changed during the replay")
    result = evidence(base, rc, output, host())
    require(not args.code or result["vscode"] is True, "Missing VS Code installation")
    write_json(output / "transition.json", result)
    print(f"Verified upgrade and rollback on {host()}. Reports in {output}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path, help="Reviewed parent beta CI directory")
    parser.add_argument("candidate", type=Path, help="Reviewed RC rehearsal CI directory")
    parser.add_argument("--out", required=True, type=Path, help="Fresh output directory")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--code", help="Also install and remove the VSIX in a temporary profile")
    mode.add_argument("--review-run", type=int, help="Review a completed RC upgrade workflow without executing SDKs")
    options = parser.parse_args()
    if options.review_run is not None:
        review(options)
    else:
        replay(options)
