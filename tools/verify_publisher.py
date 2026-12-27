"""Authenticate the complete release manifest with an independently pinned public key."""

import argparse
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

from fetch_baseline import fetch_pinned
import package_managers as packages
from sdk_artifacts import digest, require, write_json

TAP = "https://raw.githubusercontent.com/CSharpX/homebrew-tap/main/Formula/csharpx.rb"
MANIFEST = "SHA256SUMS"
SIGNATURE = MANIFEST + ".sig"


def assets(version):
    names = {f"csharpx-sdk-{version}-{target}.zip" for target in packages.TARGETS.values()}
    names.update(packages.wheel_name(key, version) for key in packages.TARGETS)
    names.update([*packages.INSTALLERS, "csharpx.rb", packages.sdist_name(version),
                  f"CSharpX.Routing.{version}.csxxpkg", f"csharpx-winget-{version}.zip",
                  f"csharpx-{version.split('-')[0]}.vsix"])
    return names


def checksums(data, version):
    expected = assets(version)
    rows = {}
    for line in data.decode("ascii").splitlines():
        match = re.fullmatch(r"([a-f0-9]{64})  ([a-zA-Z0-9_.-]+)", line)
        require(match and match[2] in expected and match[2] not in rows,
                "Malformed, unexpected or duplicate checksum entry")
        rows[match[2]] = match[1]
    require(rows.keys() == expected, f"Missing release files: {sorted(expected - rows.keys())}")
    return rows


def verify(directory, key, fingerprint, version):
    """Only read asset paths after OpenSSL authenticates the exact manifest bytes."""
    directory = directory.resolve()
    require(not key.resolve().is_relative_to(directory), "Keep the trust anchor outside the download")
    require(re.fullmatch("[a-f0-9]{64}", fingerprint), "Expected the trusted PEM file SHA-256")
    for name in (MANIFEST, SIGNATURE):
        file = directory / name
        require(file.is_file() and not file.is_symlink() and 0 < file.stat().st_size <= 65536,
                f"Missing or invalid {name}")
    with TemporaryDirectory(prefix="cx-signature-") as temp:
        work = Path(temp)
        public = work / "publisher.pem"
        public.write_bytes(key.read_bytes())
        require(digest(public) == fingerprint, "Publisher public key does not match the trusted pin")
        manifest = work / MANIFEST
        signature = work / SIGNATURE
        manifest.write_bytes((directory / MANIFEST).read_bytes())
        signature.write_bytes((directory / SIGNATURE).read_bytes())
        result = subprocess.run(["openssl", "dgst", "-sha256", "-verify", public, "-signature",
                                 signature, manifest], stdin=subprocess.DEVNULL, capture_output=True,
                                timeout=30)
        require(result.returncode == 0, "Release manifest signature failed verification")
        entries = checksums(manifest.read_bytes(), version)
        for name, sha in entries.items():
            target = directory / name
            require(target.is_file() and not target.is_symlink() and digest(target) == sha,
                    f"Missing or altered asset: {name}")
        require({p.name for p in directory.iterdir()} == {*entries, MANIFEST, SIGNATURE},
                "Unexpected unsigned file in the release directory")
        return dict(version=version, assets=entries, key_sha256=fingerprint,
                    manifest_sha256=digest(manifest), signature_sha256=digest(signature))


def public_channels(verified):
    """Retrieve fresh copies of the exact authenticated downloads. Never execute them."""
    base = f"{packages.REPOSITORY}/releases/download/v{verified['version']}"
    expected = {**verified["assets"], MANIFEST: verified["manifest_sha256"],
                SIGNATURE: verified["signature_sha256"]}
    with TemporaryDirectory(prefix="cx-public-") as folder:
        for name, sha in expected.items():
            fetch_pinned(f"{base}/{name}", Path(folder) / name, sha)
        fetch_pinned(TAP, Path(folder) / "tap.rb", expected["csharpx.rb"])
    return dict(release=base, downloads=len(expected), homebrew=TAP)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("assets", type=Path, help="Only the 15 downloads, SHA256SUMS and SHA256SUMS.sig")
    parser.add_argument("--public-key", type=Path, required=True, help="Previously trusted public PEM")
    parser.add_argument("--key-sha256", required=True, help="SHA-256 of that PEM from an independent channel")
    parser.add_argument("--public", action="store_true", help="Also compare live GitHub downloads and Homebrew tap")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.output and (args.output.exists() or args.output.resolve().is_relative_to(args.assets.resolve())):
        parser.error("Use a fresh report path outside the download directory")
    report = verify(args.assets, args.public_key, args.key_sha256, packages.version())
    if args.public:
        report["channels"] = public_channels(report)
    if args.output:
        write_json(args.output, report)
    print(f"Verified publisher signature and {len(report['assets'])} release files for {report['version']}.")
