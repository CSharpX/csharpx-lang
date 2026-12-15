"""Read verified GitHub release metadata and public, checksum-bound benchmark data."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
from zipfile import ZipFile

from package_managers import REPOSITORY, version

REPO = REPOSITORY.removeprefix("https://github.com/")


def api(path):
    return json.loads(subprocess.check_output(["gh", "api", f"repos/{REPO}/{path}"]))


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", type=int, required=True)
    parser.add_argument("--homebrew", action="store_true", help="tap was independently installed and tested")
    parser.add_argument("folder", type=Path)
    args = parser.parse_args()
    tag = "v" + version()
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    run = api(f"actions/runs/{args.run}")
    require(run["head_sha"] == sha and run["head_branch"] == "main" and run["event"] == "push"
            and run["path"] == ".github/workflows/ci.yml" and run["conclusion"] == "success",
            "Expected successful push CI at the checked-out commit")
    require(api(f"commits/{tag}")["sha"] == sha, "Release tag and checkout differ")
    release = api(f"releases/tags/{tag}")
    require(release["published_at"] and not release["draft"], "Expected a published release")
    assets = {}
    for item in release["assets"]:
        digest = item.get("digest") or ""
        require(item["state"] == "uploaded" and digest.startswith("sha256:"), "Missing release digest")
        assets[item["name"]] = dict(name=item["name"], size=item["size"], sha256=digest[7:])
    folder = args.folder
    folder.mkdir(parents=True, exist_ok=False)
    reports = folder / "benchmarks"
    reports.mkdir()
    bundle = f"csharpx-measurements-{version()}.zip"
    subprocess.run(["gh", "release", "download", tag, "--repo", REPO, "--pattern", bundle,
                    "--dir", str(folder)], check=True)
    path = folder / bundle
    require(hashlib.sha256(path.read_bytes()).hexdigest() == assets[bundle]["sha256"],
            "Incorrect benchmark bundle digest")
    with ZipFile(path) as archive:
        for name in ("source.json", "macos-arm64-0.19-final.json", "store-0.19-final.json",
                     "store-small-0.19-final.json", "task-gc-0.19-final.json", "log-ab-0.19-final.json"):
            require(archive.getinfo(name).file_size < 32 * 1024 * 1024, "Oversized benchmark report")
            (reports / name).write_bytes(archive.read(name))
    require(json.loads((reports / "source.json").read_bytes())["commit"] == sha,
            "Benchmark commit does not match the release")
    manifest = dict(version=version(), commit=sha, run_id=args.run, published_at=release["published_at"],
                    assets=list(assets.values()), compatibility=True, homebrew=args.homebrew)
    (folder / "release.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
