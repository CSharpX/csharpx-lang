"""Read verified GitHub release metadata and public, checksum-bound benchmark data."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
from zipfile import ZipFile

from package_managers import REPOSITORY, ROOT, public_version, version

sys.path.insert(0, str(ROOT / "site"))
from metrics import REPORTS, report_name

REPO = REPOSITORY.removeprefix("https://github.com/")


def api(path):
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{REPO}/{path}"]))


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def extract_reports(path, reports, digest, sha, sdk):
    require(hashlib.sha256(path.read_bytes()).hexdigest() == digest,
            "Incorrect benchmark bundle digest")
    names = ["source.json", *(report_name(slug, sdk) for slug, _, _ in REPORTS)]
    with ZipFile(path) as archive:
        entries = archive.namelist()
        for name in names:
            require(entries.count(name) == 1, f"Expected one benchmark file named {name}")
            require(archive.getinfo(name).file_size < 32 * 1024 * 1024, "Oversized benchmark report")
        source = json.loads(archive.read("source.json"))
        require(source.get("commit") == sha, "Benchmark commit does not match the release")
        require(source.get("version") == sdk, "Benchmark SDK version does not match the release")
        if "reports_sha256" in source:
            actual = {name: hashlib.sha256(archive.read(name)).hexdigest() for name in names[1:]}
            require(source["reports_sha256"] == actual, "Benchmark report hashes differ from source.json")
        reports.mkdir()
        for name in names:
            (reports / name).write_bytes(archive.read(name))


def download_benchmarks(sdk, tag, sha, folder):
    release = api(f"releases/tags/{tag}")
    require(release["published_at"] and not release["draft"], "Expected a published release")
    assets = {}
    for item in release["assets"]:
        digest = item.get("digest") or ""
        require(item["state"] == "uploaded" and digest.startswith("sha256:"), "Missing release digest")
        require(item["name"] not in assets, "Duplicate release asset")
        assets[item["name"]] = dict(name=item["name"], size=item["size"], sha256=digest[7:])
    bundle = f"csharpx-measurements-{sdk}.zip"
    require(bundle in assets, f"Missing benchmark bundle {bundle}")
    folder.mkdir(parents=True, exist_ok=False)
    subprocess.run(["gh", "release", "download", tag, "--repo", REPO, "--pattern", bundle,
                    "--dir", str(folder)], check=True)
    extract_reports(folder / bundle, folder / "benchmarks", assets[bundle]["sha256"], sha, sdk)
    return release, assets


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--run", type=int, help="verified push CI run ID for the release at HEAD")
    mode.add_argument("--public-release", action="store_true",
                      help="fetch verified assets and benchmark reports from the latest public release")
    parser.add_argument("--homebrew", action="store_true", help="tap was independently installed and tested")
    parser.add_argument("folder", type=Path)
    args = parser.parse_args()
    if args.public_release:
        sdk = public_version()
        tag = "v" + sdk
        sha = api(f"commits/{tag}")["sha"]
        release, assets = download_benchmarks(sdk, tag, sha, args.folder)
        manifest = dict(version=sdk, commit=sha, published_at=release["published_at"],
                        assets=list(assets.values()), compatibility=True, homebrew=args.homebrew)
        (args.folder / "public_release.json").write_text(
            json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        return
    sdk = version()
    tag = "v" + sdk
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    run = api(f"actions/runs/{args.run}")
    require(run["head_sha"] == sha and run["head_branch"] == "main" and run["event"] == "push"
            and run["path"] == ".github/workflows/ci.yml" and run["conclusion"] == "success",
            "Expected successful push CI at the checked-out commit")
    require(api(f"commits/{tag}")["sha"] == sha, "Release tag and checkout differ")
    release, assets = download_benchmarks(sdk, tag, sha, args.folder)
    manifest = dict(version=sdk, commit=sha, run_id=args.run, published_at=release["published_at"],
                    assets=list(assets.values()), compatibility=True, homebrew=args.homebrew)
    (args.folder / "release.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
