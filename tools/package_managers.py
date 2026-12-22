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
VERSION = r"\d+\.\d+\.\d+(?:-[a-zA-Z0-9.-]+)?"
INSTALLERS = ("install.sh", "install.ps1")
TARGETS = {
    "mac_arm": "aarch64-apple-darwin",
    "mac_intel": "x86_64-apple-darwin",
    "linux": "x86_64-unknown-linux-gnu",
    "windows": "x86_64-pc-windows-msvc",
}
WHEEL_TAGS = {
    "mac_arm": "macosx_11_0_arm64",
    "mac_intel": "macosx_10_15_x86_64",
    "linux": "manylinux_2_35_x86_64",
    "windows": "win_amd64",
}


def pep440_version(ver=None):
    """Map SemVer prereleases (0.34.0-alpha.1) to PEP 440 (0.34.0a1)."""
    raw = ver or version()
    if "-" not in raw:
        return raw
    base, pre = raw.split("-", 1)
    match = re.fullmatch(r"(alpha|beta|rc)\.(\d+)", pre)
    if not match:
        raise ValueError(f"Cannot convert {raw!r} to a PEP 440 version")
    tag = {"alpha": "a", "beta": "b", "rc": "rc"}[match[1]]
    return f"{base}{tag}{match[2]}"


def wheel_name(key, ver=None):
    return f"csharpx-{pep440_version(ver)}-py3-none-{WHEEL_TAGS[key]}.whl"


def sdist_name(ver=None):
    return f"csharpx-{pep440_version(ver)}.tar.gz"


def version():
    """The candidate SDK built from this checkout."""
    cargo = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(rf'^version\s*=\s*"({VERSION})"\s*$', cargo, re.M)
    if not match:
        raise ValueError("Expected an SDK release version in Cargo.toml")
    return match[1]


def installer_pin(name, text):
    """Find the single SDK assignment. Preserve the independent LLVM-MinGW pin."""
    key = r"\$" if name == "install.ps1" else ""
    quote = "'" if key else ""
    assignment = rf"(?im)^[ \t]*{key}version[ \t]*=[ \t]*"
    pin = re.search(rf"{assignment}{quote}({VERSION}){quote}$", text)
    releases = re.findall(rf"(?im)^[ \t]*{key}release[ \t]*=[ \t]*(.*)$", text)
    if not pin or len(re.findall(assignment, text)) != 1:
        raise ValueError(f"Expected one SDK version pin in {name}")
    if releases != [f'"{REPOSITORY}/releases/download/v$version"']:
        raise ValueError(f"Unexpected release URL in {name}")
    return pin


def public_version(root=ROOT):
    """Check user-facing links against the SDK currently offered by both scripts."""
    pins = {installer_pin(name, (root / name).read_text(encoding="utf-8"))[1] for name in INSTALLERS}
    if len(pins) != 1:
        raise ValueError("Public installer versions differ")
    published = pins.pop()
    base = f"{REPOSITORY}/releases/download/v{published}/"
    allowed = {*INSTALLERS, "SHA256SUMS", f"csharpx-{published.split('-')[0]}.vsix",
               f"CSharpX.Routing.{published}.csxxpkg", f"csharpx-winget-{published}.zip",
               sdist_name(published)}
    allowed.update(f"csharpx-sdk-{published}-{host}.zip" for host in TARGETS.values())
    allowed.update(wheel_name(key, published) for key in WHEEL_TAGS)
    downloads = {base + name for name in allowed}
    for doc in ("README.md", "docs/install.md"):
        text = (root / doc).read_text(encoding="utf-8")
        urls = re.findall(r"[^\s(`]*/releases/download/[^\s)`]+", text)
        tags = re.findall(rf"{re.escape(REPOSITORY)}/releases/tag/([^\s)]+)", text)
        sources = re.findall(rf"{re.escape(REPOSITORY)}/blob/([^/]+)/install\.(?:sh|ps1)", text)
        if (set(tags + sources) != {f"v{published}"} or not tags or
                not all(base + name in urls for name in INSTALLERS) or not set(urls) <= downloads):
            raise ValueError(f"Missing or stale public release URL in {doc}")
    return published


def candidate_installers():
    """Render the exact bytes used for clean installs, staging and site checks."""
    public_version()
    candidate = version()
    scripts = {}
    for name in INSTALLERS:
        text = (ROOT / name).read_text(encoding="utf-8")
        pin = installer_pin(name, text)
        text = text[:pin.start(1)] + candidate + text[pin.end(1):]
        if installer_pin(name, text)[1] != candidate:
            raise ValueError(f"Failed to pin {name} to {candidate}")
        scripts[name] = text.encode("utf-8")
    return scripts


def installers(output):
    """Write the candidate scripts only into a fresh, isolated directory."""
    scripts = candidate_installers()
    output.mkdir()
    for name, data in scripts.items():
        (output / name).write_bytes(data)
    return [output / name for name in scripts]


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
