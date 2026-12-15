"""Generate a Homebrew tap formula and WinGet manifests from verified SDK archives."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
from string import Template
from zipfile import BadZipFile, ZipFile, ZipInfo, ZIP_DEFLATED


ROOT = Path(__file__).resolve().parents[1]
TEMPLATES = ROOT / "packaging"
REPOSITORY = "https://github.com/CSharpX/csharpx-lang"
TARGETS = {
    "mac_arm": "aarch64-apple-darwin",
    "mac_intel": "x86_64-apple-darwin",
    "linux": "x86_64-unknown-linux-gnu",
    "windows": "x86_64-pc-windows-msvc",
}


def version():
    cargo = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"(\d+\.\d+\.\d+(?:-[a-zA-Z0-9.-]+)?)"\s*$', cargo, re.M)
    if not match:
        raise ValueError("Expected an SDK release version in Cargo.toml")
    return match[1]


def sdk_name(key):
    return f"csharpx-sdk-{version()}-{TARGETS[key]}.zip"


def check_archive(path, key):
    if path.name != sdk_name(key):
        raise ValueError(f"Expected {sdk_name(key)}, got {path.name}")
    executable = "csxx.exe" if key == "windows" else "csxx"
    member = f"{path.stem}/bin/{executable}"
    with ZipFile(path) as archive:
        names = archive.namelist()
        if names.count(member) != 1 or not archive.getinfo(member).file_size:
            raise ValueError(f"Expected one nonempty {member} in {path}")
        if key != "windows" and not (archive.getinfo(member).external_attr >> 16) & 0o111:
            raise ValueError(f"Missing execute permission on {member}")
        if any(not n.startswith(f"{path.stem}/") or ".." in n.split("/") or "\\" in n for n in names):
            raise ValueError(f"Unexpected SDK directory layout in {path}")
        if archive.testzip() is not None:
            raise ValueError(f"Corrupt archive {path}")
    digest = sha256(path.read_bytes()).hexdigest()
    sums = path.parent / "SHA256SUMS"
    if sums.exists():
        entries = re.findall(rf"^([a-fA-F0-9]{{64}}) [ *]{re.escape(path.name)}$",
                             sums.read_text(encoding="utf-8"), re.M)
        if [entry.lower() for entry in entries] != [digest]:
            raise ValueError(f"Missing, duplicate or incorrect SHA256SUMS entry for {path.name}")
    return digest


def render(name, values):
    source = (TEMPLATES / f"{name}.in").read_text(encoding="utf-8")
    return Template(source).substitute(values, repository=REPOSITORY, version=version(),
                                       download=f"{REPOSITORY}/releases/download/v{version()}").encode()


def winget(output, sdk):
    values = {"windows": sdk.name, "windows_stem": sdk.stem,
              "windows_sha256": check_archive(sdk, "windows").upper()}
    manifests = output / "manifests/c/CSharpX/SDK" / version()
    manifests.mkdir(parents=True, exist_ok=True)
    bundle = output / f"csharpx-winget-{version()}.zip"
    with ZipFile(bundle, "w") as archive:
        for suffix in ("", ".installer", ".locale.en-US"):
            name = f"CSharpX.SDK{suffix}.yaml"
            content = render(name, values)
            (manifests / name).write_bytes(content)
            entry = ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, content, compress_type=ZIP_DEFLATED)
    return manifests, bundle


def generate(assets, output):
    values = {}
    for key in ("mac_arm", "mac_intel", "linux"):
        sdk = assets / sdk_name(key)
        values[key] = sdk.name
        values[f"{key}_sha256"] = check_archive(sdk, key)
    manifests, bundle = winget(output, assets / sdk_name("windows"))
    formula = output / "Formula/csharpx.rb"
    formula.parent.mkdir(parents=True, exist_ok=True)
    formula.write_bytes(render(formula.name, values))
    return formula, manifests, bundle


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--assets", type=Path, required=True, help="directory with all four SDK ZIPs")
    parser.add_argument("--output", type=Path, default=ROOT / "target/packages")
    args = parser.parse_args()
    try:
        for path in generate(args.assets, args.output):
            print(path)
    except (OSError, ValueError, BadZipFile) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
