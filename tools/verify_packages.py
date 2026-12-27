"""Exercise packaging offline. Pass real release assets or a Windows SDK for extra checks."""

import argparse
from hashlib import sha256
from pathlib import Path
import shutil
import subprocess
import tarfile
from tempfile import TemporaryDirectory
from zipfile import ZipFile, ZipInfo

import package_managers as packages
import package_pypi as pypi


def require(value, message):
    if not value:
        raise SystemExit(message)


def verify_winget(sdk, manifests, bundle, schemas):
    with ZipFile(bundle) as archive:
        names = {p.name for p in manifests.glob("*.yaml")}
        require(len(names) == 3 and sorted(names) == sorted(archive.namelist()),
                "Expected three WinGet manifests at the root of the ZIP")
        for name in names:
            data = (manifests / name).read_bytes()
            require(archive.read(name) == data, f"ZIP contents differ for {name}")
            text = data.decode()
            require("PackageIdentifier: CSharpX.SDK\n" in text and
                    f"PackageVersion: {packages.version()}\n" in text,
                    f"Wrong package identity for {name}")
            if schemas:
                import json
                import jsonschema
                import yaml
                document = yaml.safe_load(text)
                schema = schemas / f"{document['ManifestType']}.json"
                jsonschema.validate(document, json.loads(schema.read_text(encoding="utf-8")))
    installer = (manifests / "CSharpX.SDK.installer.yaml").read_text(encoding="utf-8")
    digest = sha256(sdk.read_bytes()).hexdigest().upper()
    for field in ("InstallerType: zip", "NestedInstallerType: portable",
                  f"RelativeFilePath: {sdk.stem}\\bin\\csxx.exe", "PortableCommandAlias: csxx",
                  f"InstallerUrl: {packages.REPOSITORY}/releases/download/v{packages.version()}/{sdk.name}",
                  f"InstallerSha256: {digest}", "PackageIdentifier: LLVM.LLVM"):
        require(f"{field}\n" in installer, f"Missing WinGet field {field}")
    if shutil.which("winget"):
        subprocess.run(["winget", "validate", str(manifests)], check=True, timeout=60)
    else:
        print("WinGet CLI unavailable. Skipped winget validate.")


def verify(assets, output, schemas):
    # A four-ZIP input needs no installers. On the staged release require
    # both scripts and compare every byte to the clean-install candidates.
    if any((assets / name).exists() for name in (*packages.INSTALLERS, "csharpx.rb")):
        for name, data in packages.candidate_installers().items():
            require((assets / name).is_file() and (assets / name).read_bytes() == data,
                    f"Missing or stale staged {name}")
    formula, manifests, bundle = packages.generate(assets, output)
    text = formula.read_text(encoding="utf-8")
    for key in ("mac_arm", "mac_intel", "linux"):
        path = assets / packages.sdk_name(key)
        digest = sha256(path.read_bytes()).hexdigest()
        url = f"{packages.REPOSITORY}/releases/download/v{packages.version()}/{path.name}"
        require(f'url "{url}"' in text and f'sha256 "{digest}"' in text,
                f"Incorrect Homebrew asset for {key}")
    if shutil.which("ruby"):
        subprocess.run(["ruby", "-c", str(formula)], check=True, timeout=30)
    verify_winget(assets / packages.sdk_name("windows"), manifests, bundle, schemas)
    verify_pypi(assets, output / "pypi")


def verify_pypi(assets, output):
    built = pypi.generate(assets, output)
    py_ver = packages.pep440_version()
    require(len(built) == len(packages.TARGETS) + 1, "Expected four wheels and one sdist")
    for key in packages.TARGETS:
        whl = output / packages.wheel_name(key)
        require(whl.is_file(), f"Missing wheel {whl.name}")
        if any(assets.glob("*.whl")):
            staged = assets / whl.name
            pypi.check_wheel(staged, whl)
            whl = staged
        exe = "csxx.exe" if key == "windows" else "csxx"
        sdk_zip = assets / packages.sdk_name(key)
        with ZipFile(sdk_zip) as src:
            expected_bin = src.read(f"{sdk_zip.stem}/bin/{exe}")
        with ZipFile(whl) as zf:
            require(zf.testzip() is None, f"Corrupt wheel {whl}")
            bundled_member = f"csharpx/sdk/bin/{exe}"
            require(zf.read(bundled_member) == expected_bin, f"Wheel binary mismatch in {whl.name}")
            if key != "windows":
                require(bool((zf.getinfo(bundled_member).external_attr >> 16) & 0o111),
                        f"Missing execute bit in {whl.name}")
            dist = f"csharpx-{py_ver}.dist-info"
            wheel_meta = zf.read(f"{dist}/WHEEL").decode("utf-8")
            require(f"Tag: py3-none-{packages.WHEEL_TAGS[key]}\n" in wheel_meta,
                    f"Unexpected wheel tag in {whl.name}")
            entry_pts = zf.read(f"{dist}/entry_points.txt").decode("utf-8")
            require("csxx = csharpx.cli:main" in entry_pts, f"Missing csxx entry point in {whl.name}")
            record = zf.read(f"{dist}/RECORD").decode("utf-8").strip().splitlines()
            require(record[-1] == f"{dist}/RECORD,,", f"Invalid RECORD trailer in {whl.name}")
    sdist = output / packages.sdist_name()
    require(sdist.is_file(), f"Missing sdist {sdist.name}")
    with tarfile.open(sdist, "r:gz") as tf:
        names = set(tf.getnames())
        for expected in ("pyproject.toml", "PKG-INFO", "csharpx/__init__.py", "csharpx/cli.py"):
            require(f"csharpx-{py_ver}/{expected}" in names, f"Missing {expected} in {sdist.name}")


def check_installers(folder):
    public = packages.public_version()
    candidate = packages.version()
    originals = {name: (packages.ROOT / name).read_bytes() for name in packages.INSTALLERS}
    paths = packages.installers(folder / "candidate")
    require({p.name for p in paths} == originals.keys(), "Missing installer")
    for path in paths:
        original = originals[path.name]
        require((packages.ROOT / path.name).read_bytes() == original, "Changed the public installer")
        require(path.read_bytes() == original.replace(public.encode(), candidate.encode(), 1),
                f"Unexpected changes to candidate {path.name}")

    # Reject public version drift even while the candidate version differs.
    checkout = folder / "public"
    (checkout / "docs").mkdir(parents=True)
    for name in (*packages.INSTALLERS, "README.md", "docs/install.md"):
        shutil.copyfile(packages.ROOT / name, checkout / name)
    require(packages.public_version(checkout) == public, "Unexpected public SDK version")
    for name, old, new in (
        ("install.ps1", public, "0.0.0-stale"),
        ("install.sh", f"version={public}", f"version={public}\nversion={public}"),
        ("install.ps1", packages.REPOSITORY, "https://example.org"),
        ("README.md", f"/v{public}/install.ps1", "/v0.0.0-stale/install.ps1"),
        ("README.md", "/SHA256SUMS", "/missing.zip"),
        ("docs/install.md", f"/v{public}/install.sh", "/v0.0.0-stale/install.sh"),
    ):
        path = checkout / name
        text = path.read_text(encoding="utf-8")
        path.write_text(text.replace(old, new, 1), encoding="utf-8")
        try:
            packages.public_version(checkout)
        except ValueError:
            path.write_text(text, encoding="utf-8")
        else:
            raise SystemExit(f"Failed to reject invalid public {name}")
    print(f"Verified public v{public} and candidate v{candidate} installers.")


def fixtures(assets):
    assets.mkdir()
    sums = []
    for key in packages.TARGETS:
        sdk = assets / packages.sdk_name(key)
        executable = "csxx.exe" if key == "windows" else "csxx"
        with ZipFile(sdk, "w") as archive:
            entry = ZipInfo(f"{sdk.stem}/bin/{executable}")
            entry.external_attr = 0o100755 << 16
            archive.writestr(entry, key)
        sums.append(f"{sha256(sdk.read_bytes()).hexdigest()}  {sdk.name}\n")
    return "".join(sums)


def reject_invalid(assets, output, sums):
    def reject(reason):
        try:
            packages.generate(assets, output)
        except (FileNotFoundError, ValueError) as error:
            require(reason in str(error), f"Unexpected error: {error}")
        else:
            raise SystemExit(f"Failed to reject invalid {reason}")

    for name in packages.INSTALLERS:
        script = assets / name
        data = script.read_bytes()
        script.write_bytes(data + b"# unexpected edit\n")
        try:
            verify(assets, output, None)
        except SystemExit as error:
            require(f"stale staged {name}" in str(error), f"Unexpected error: {error}")
        else:
            raise SystemExit(f"Accepted modified {name}")
        script.write_bytes(data)
    checksums = assets / "SHA256SUMS"
    for invalid in (sums + sums, sums[1:], "0" * 64 + sums[64:]):
        checksums.write_text(invalid, encoding="utf-8")
        reject("SHA256SUMS")
    checksums.unlink()
    sdk = assets / packages.sdk_name("windows")
    with ZipFile(sdk, "w") as archive:
        archive.writestr("csxx.exe", "wrong location")
    reject("bin/csxx.exe")
    sdk.unlink()
    reject(sdk.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    inputs = parser.add_mutually_exclusive_group()
    inputs.add_argument("--assets", type=Path, help="verify all four SDK archives")
    inputs.add_argument("--winget-sdk", type=Path, help="verify the Windows SDK only")
    parser.add_argument("--schemas", type=Path, help="optional directory of WinGet schemas")
    args = parser.parse_args()
    with TemporaryDirectory(prefix="CSharpX packages ") as temp:
        root = Path(temp)
        if args.winget_sdk:
            verify_winget(args.winget_sdk, *packages.winget(root, args.winget_sdk), args.schemas)
            print("Verified WinGet manifests for the Windows SDK.")
        elif args.assets:
            verify(args.assets, root, args.schemas)
            print("Verified Homebrew and WinGet packages for four SDKs.")
        else:
            check_installers(root)
            assets = root / "assets"
            sums = fixtures(assets)
            for name in packages.INSTALLERS:
                shutil.copyfile(root / "candidate" / name, assets / name)
            (assets / "SHA256SUMS").write_text(sums, encoding="utf-8")
            verify(assets, root, args.schemas)
            reject_invalid(assets, root, sums)
            print("Package fixture checks passed, including bad checksums and missing assets.")


if __name__ == "__main__":
    main()
