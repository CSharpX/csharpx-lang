"""Stage one tested SDK set as direct GitHub Release downloads. No upload or signing."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
from tempfile import TemporaryDirectory
from zipfile import ZipFile

import package_managers as packages

ROOT = packages.ROOT


def verify_sdk(path, host):
    packages.check_archive(path, host)
    exe = "csxx.exe" if host == "windows" else "csxx"
    with ZipFile(path) as archive:
        for file in ("LICENSE", "THIRD-PARTY-NOTICES.md", "examples/Hello/Program.csxx",
                     "examples/StoreApi/Program.csxx", "docs/memory.md", "Cargo.lock"):
            data = archive.read(f"{path.stem}/{file}")
            if not data or (file != "THIRD-PARTY-NOTICES.md" and data != (ROOT / file).read_bytes()):
                raise ValueError(f"Unexpected {file} in {path}")
        binary = archive.read(f"{path.stem}/bin/{exe}")
    # Check the actual host architecture before advertising a download.
    if host == "windows":
        offset = int.from_bytes(binary[60:64], "little")
        valid = binary.startswith(b"MZ") and binary[offset:offset + 6] == b"PE\0\0\x64\x86"
    elif host == "linux":
        valid = binary.startswith(b"\x7fELF\x02\x01") and binary[18:20] == b"\x3e\0"
    else:
        cpu = b"\x0c" if host == "mac_arm" else b"\x07"
        valid = binary.startswith(b"\xcf\xfa\xed\xfe" + cpu + b"\0\0\x01")
    if not valid:
        raise ValueError(f"Unexpected architecture in {path}")


def prepare(inputs, output):
    version = packages.version()
    extension = json.loads((ROOT / "editors/vscode/package.json").read_bytes())["version"]
    if extension != version.split("-")[0]:
        raise ValueError("Extension and SDK versions differ")
    files = []
    for host in packages.TARGETS:
        sdk = inputs / packages.sdk_name(host)
        verify_sdk(sdk, host)
        files.append(sdk)
    vsix = inputs / f"csharpx-{extension}.vsix"
    with ZipFile(vsix) as archive:
        if archive.testzip() or json.loads(archive.read("extension/package.json"))["version"] != extension:
            raise ValueError("Invalid VSIX")
    routes = inputs / f"CSharpX.Routing.{version}.csxxpkg"
    package = json.loads(routes.read_bytes())
    if package["name"] != "CSharpX.Routing" or package["version"] != version:
        raise ValueError("Invalid routing package")
    files.extend([vsix, routes])
    for name in ("install.sh", "install.ps1"):
        script = ROOT / name
        if not re.search(rf"(?m)^\s*\$?version\s*=\s*['\"]?{re.escape(version)}['\"]?\s*$",
                         script.read_text(encoding="utf-8")):
            raise ValueError(f"Stale release pin in {name}")
        files.append(script)
    for doc in ("README.md", "docs/install.md"):
        content = (ROOT / doc).read_text(encoding="utf-8")
        urls = re.findall(r"/releases/download/([^/\s]+)/([a-zA-Z0-9_.-]+)", content)
        if not urls or any(tag != f"v{version}" or name not in {f.name for f in files} | {"SHA256SUMS"}
                           for tag, name in urls):
            raise ValueError(f"Missing or stale release URL in {doc}")
    if output.exists():
        raise ValueError(f"Use a fresh output directory: {output}")
    output.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=output.parent) as directory:
        staging = Path(directory) / "assets"
        staging.mkdir()
        formula, _, local_manifest = packages.generate(inputs, Path(directory) / "packages")
        files.extend([formula, local_manifest])
        checksums = []
        for file in sorted(files, key=lambda path: path.name):
            dest = staging / file.name
            shutil.copyfile(file, dest)
            checksums.append(f"{hashlib.sha256(dest.read_bytes()).hexdigest()}  {dest.name}\n")
        (staging / "SHA256SUMS").write_bytes("".join(checksums).encode())
        staging.rename(output)
    print(f"Staged {len(files)} files for v{version} and SHA256SUMS in {output}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inputs", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    prepare(args.inputs, args.output)
