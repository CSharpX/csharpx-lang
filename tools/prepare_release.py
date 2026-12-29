"""Stage one tested SDK set as direct GitHub Release downloads. No upload or signing."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
from zipfile import ZipFile

import package_managers as packages
import package_pypi as pypi
from package_sdk import sdk_document, verify_proof_assets
from sdk_artifacts import verify_architecture

ROOT = packages.ROOT


def verify_sdk(path, host):
    packages.check_archive(path, host)
    exe = "csxx.exe" if host == "windows" else "csxx"
    with ZipFile(path) as archive:
        if len(archive.namelist()) != len(set(archive.namelist())):
            raise ValueError(f"Duplicate SDK entries in {path}")
        verify_proof_assets(lambda name: archive.read(f"{path.stem}/{name}"))
        for file in ("LICENSE", "examples/Hello/Program.csxx",
                     "examples/InventoryApi/Program.csxx", "examples/InventoryApi/Inventory.csxx",
                     "examples/InventoryClient/Program.csxx", "docs/backend-stability.md",
                     "examples/OrdersApi/Program.csxx", "examples/OrdersApi/Orders.csxx",
                     "examples/OrdersApi/README.md", "examples/OrdersApi/OrdersApi.csxxproj",
                     "examples/CSharpX.Routing/RouteNext.csxx", "stdlib/Postgres.csxx",
                     "stdlib/Jwt.csxx", "stdlib/Stopwatch.csxx", "docs/service-operations.md",
                     "docs/postgres.md", "docs/middleware.md", "docs/latency.md",
                     "examples/StoreApi/Program.csxx", "examples/StoreApi/Notes.csxx",
                     "docs/codegen32.md", "docs/codegen33.md", "docs/gc-pause.md", "examples/ByteSearch/Program.csxx",
                     "stdlib/BinaryPrimitives.csxx", "stdlib/XxHash32.csxx", "stdlib/Utf8Parser.csxx", "stdlib/ReadOnlySpan.csxx",
                     "examples/PacketEditor/Program.csxx", "docs/gc-profile.md",
                     "examples/AbiProbe/Program.csxx", "examples/AbiProbe/probe.c",
                     "examples/LeasedCopy/Program.csxx", "examples/CapacityApi/Program.csxx",
                     "examples/CapacityApi/CapacityServer.csxx", "stdlib/Listener.csxx",
                     "examples/RewardPoints/Program.csxx", "stdlib/Linq.csxx",
                     "docs/functions.md", "docs/generic-inference.md", "docs/incremental-builds.md",
                     "docs/listener-capacity.md", "docs/listener-profile.md",
                     "docs/memory.md", "docs/stability.md", "docs/quality-results.md",
                     "docs/release-rehearsal.md", "Cargo.lock"):
            data = archive.read(f"{path.stem}/{file}")
            # SDK guides point to source-only trees in the checked-out repository.
            if not data or data != sdk_document(file):
                raise ValueError(f"Unexpected {file} in {path}")
        binary = archive.read(f"{path.stem}/bin/{exe}")
    verify_architecture(binary, packages.TARGETS[host])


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
    if output.exists():
        raise ValueError(f"Use a fresh output directory: {output}")
    output.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=output.parent) as directory:
        staging = Path(directory) / "assets"
        staging.mkdir()
        files.extend(packages.installers(Path(directory) / "installers"))
        formula, _, local_manifest = packages.generate(inputs, Path(directory) / "packages")
        pypi_files = pypi.generate(inputs, Path(directory) / "pypi")
        # Preserve the bytes installed on each host. Recompressing in the
        # staging job can change their digests across zlib versions.
        if any(inputs.glob("*.whl")):
            for i, built in enumerate(pypi_files):
                if built.suffix == ".whl":
                    tested = inputs / built.name
                    pypi.check_wheel(tested, built)
                    pypi_files[i] = tested
        files.extend([formula, local_manifest, *pypi_files])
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
