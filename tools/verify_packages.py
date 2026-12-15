"""Exercise packaging offline. Pass real release assets or a Windows SDK for extra checks."""

import argparse
from hashlib import sha256
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
from zipfile import ZipFile, ZipInfo

import package_managers as packages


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
            assets = root / "assets"
            sums = fixtures(assets)
            (assets / "SHA256SUMS").write_text(sums, encoding="utf-8")
            verify(assets, root, args.schemas)
            reject_invalid(assets, root, sums)
            print("Package fixture checks passed, including bad checksums and missing assets.")


if __name__ == "__main__":
    main()
