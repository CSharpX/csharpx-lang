"""Fetch the checksum-pinned previous public SDK and VSIX for this native runner."""

import argparse
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from package_managers import REPOSITORY, TARGETS, wheel_name
from sdk_artifacts import ROOT, digest, host, require


def fetch_pinned(url, dest, expected):
    if not dest.exists():
        with TemporaryDirectory(dir=dest.parent) as work:
            temp = Path(work) / dest.name
            subprocess.run(["curl", "-q", "--proto", "=https", "--proto-redir", "=https",
                            "-fsSL", "--retry", "3", "--max-time", "180", url, "-o", temp],
                           check=True, timeout=760)
            require(digest(temp) == expected, f"Checksum mismatch for {dest.name}")
            temp.replace(dest)
    require(not dest.is_symlink() and digest(dest) == expected,
            f"Unexpected previous release bytes in {dest}")


def fetch(folder, installation=False):
    pins = json.loads((ROOT / "tests/sdk/baseline.json").read_bytes())
    version = pins["version"]
    files = [f"csharpx-sdk-{version}-{host()}.zip", f"csharpx-{version.split('-')[0]}.vsix"]
    if installation:
        key = next(k for k, triple in TARGETS.items() if triple == host())
        files.extend([wheel_name(key, version), "install.ps1" if os.name == "nt" else "install.sh",
                      "SHA256SUMS"])
    folder.mkdir(parents=True, exist_ok=True)
    for name in files:
        dest = folder / name
        expected = pins["assets"][name]
        fetch_pinned(f"{REPOSITORY}/releases/download/v{version}/{name}", dest, expected)
        print(f"{expected}  {dest}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--installation", action="store_true", help="Also fetch the host installer and wheel")
    options = parser.parse_args()
    fetch(options.folder, options.installation)
