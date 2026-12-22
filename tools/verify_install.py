"""Exercise the release installers with a local SDK ZIP and an isolated home."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory

import package_managers as packages

WINDOWS = os.name == "nt"


def run(command, cwd, env, failure=None):
    result = subprocess.run(command, cwd=cwd, env=env, capture_output=True,
                            encoding="utf-8", errors="replace",
                            timeout=480)
    log = result.stdout + result.stderr
    if failure:
        if result.returncode and failure in log:
            return
        raise SystemExit(f"Expected rejection containing {failure!r}, got {log!r}")
    if result.returncode:
        raise SystemExit(f"{command!r} failed ({result.returncode})\n{log}")
    return result.stdout


def verify_tools(command, folder, env):
    # Stop at a stub sudo. Exercise the distro guard and exact package list
    # without touching the host's package manager, even on Ubuntu CI.
    stub = folder / "Tools"
    stub.mkdir()
    for name in ("sudo", "apt-get"):
        tool = stub / name
        tool.write_text('#!/bin/sh\necho "Stub $*"\nexit 2\n')
        tool.chmod(0o755)
    release = Path("/etc/os-release")
    values = {}
    if release.exists():
        for line in release.read_text().splitlines():
            key, _, value = line.partition("=")
            values[key] = value.strip('"')
    if (values.get("ID"), values.get("VERSION_ID")) == ("ubuntu", "24.04"):
        expected = "Stub apt-get install clang build-essential unzip libcurl4-openssl-dev libsqlite3-dev"
    else:
        expected = "--with-tools requires Ubuntu 24.04"
    run([*command, "--with-tools"], folder, {**env, "PATH": f"{stub}:{env['PATH']}"}, expected)


def verify(folder, archive, with_llvm):
    version = packages.version()
    scripts = folder / "Candidate Installers"
    packages.installers(scripts)
    home = folder / "Clean Home"
    assets = folder / "SDK Assets"
    home.mkdir()
    assets.mkdir()
    env = {**os.environ, "HOME": str(home), "USERPROFILE": str(home), "LOCALAPPDATA": str(home),
           "SHELL": "/bin/zsh", "NO_PROXY": "127.0.0.1", "no_proxy": "127.0.0.1"}
    profile = home / ".zshrc"
    profile.write_text("# User settings\n")
    if WINDOWS:
        # Always opt out of persistent changes to the real user's registry.
        root = home / "CSharpX"
        command = ["powershell.exe", "-NoProfile", "-NonInteractive", "-File",
                   scripts / "install.ps1", "-NoModifyPath", "-AssetDir", assets]
        if with_llvm:
            command.append("-WithLLVM")
            env.pop("CSXX_CLANG", None)
            env.pop("CSXX_CLANG_FORMAT", None)
    else:
        root = home / ".csharpx"
        command = ["sh", scripts / "install.sh", "--asset-dir", assets]
    sdk = root / version
    binary = sdk / "bin" / ("csxx.exe" if WINDOWS else "csxx")
    checksums = assets / "SHA256SUMS"
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    line = f"{digest}  {archive.name}\n"
    sums = f"{'0' * 64}  {archive.name}.other\n" + line
    checksums.write_bytes(sums.encode())
    zip_path = assets / archive.name
    zip_path.write_bytes(b"Broken download")
    run(command, folder, env, "SHA-256 mismatch")
    if sdk.exists() or profile.read_text() != "# User settings\n":
        raise SystemExit("A corrupt download modified the SDK or shell profile")
    shutil.copyfile(archive, zip_path)
    if not WINDOWS:
        verify_tools(command, folder, env)
        run([*command, "--no-modify-path"], folder, env)
        if profile.read_text() != "# User settings\n":
            raise SystemExit("--no-modify-path changed the profile")
    print(run(command, folder, env), end="")
    if not binary.is_file():
        raise SystemExit("Installer did not place the expected compiler")
    saved = sdk / "examples" / "Hello" / "Program.csxx"
    saved.write_text("// Keep local edits\n")
    run(command, folder, env)
    compiler = binary.read_bytes()
    binary.write_bytes(b"Unrelated file")
    run(command, folder, env, "Another SDK already exists")
    if binary.read_bytes() != b"Unrelated file":
        raise SystemExit("Installer overwrote an unrelated file")
    binary.write_bytes(compiler)
    checksums.write_bytes((sums + line).encode())
    run(command, folder, env, "exactly one checksum")
    if saved.read_text() != "// Keep local edits\n" or list(root.glob(".install.*")):
        raise SystemExit("Reinstall discarded local edits or left staging files")

    if WINDOWS:
        # No profile writes. Simulate the PATH entry for this subprocess only.
        if with_llvm:
            system = Path(os.environ["SystemRoot"]) / "System32"
            env["PATH"] = str(system)
        env["PATH"] = str(binary.parent) + os.pathsep + env["PATH"]
        prefix = ["cmd.exe", "/d", "/c", "csxx"]
    else:
        if not profile.read_text().startswith("# User settings\n") or profile.read_text().count("# CSharpX SDK") != 1:
            raise SystemExit("Profile entry was lost or duplicated")
        env["PATH"] = run(["sh", "-c", '. "$HOME/.zshrc"; . "$HOME/.zshrc"; printf %s "$PATH"'],
                          folder, env)
        if env["PATH"].split(os.pathsep).count(str(root / "bin")) != 1:
            raise SystemExit("Repeated profile loads duplicated the SDK path")
        prefix = ["csxx"]
    selected = shutil.which("csxx.exe" if WINDOWS else "csxx", path=env["PATH"])
    if not selected or not binary.samefile(selected):
        raise SystemExit("PATH selects a different csxx")
    run([*prefix, "new", "console", "-o", "HelloWorld"], folder, env)
    output = run([*prefix, "run", "HelloWorld"], folder, env)
    if output != "Hello, World!\n":
        raise SystemExit(f"Unexpected first run: {output!r}")
    if with_llvm:
        doctor = run([*prefix, "doctor"], folder, env)
        if "x86_64-w64-mingw32-clang.exe" not in doctor:
            raise SystemExit(f"Private LLVM-MinGW was not detected:\n{doctor}")
        result = run([*prefix, "run", "examples/PairedRequests"], sdk, env)
        if result != "GET /first\nPOST /second\n":
            raise SystemExit(f"Private toolchain failed the HTTP smoke test: {result!r}")
        print("Verified private LLVM-MinGW and the native HTTP client and listener.")
        # No host Clang or C development tools are available on this PATH.
        abi = json.loads(run([*prefix, "abi", "examples/AbiProbe", "--struct", "Packet"], sdk, env))
        offsets = [field["offset"] for field in abi["fields"]]
        if (abi["size"], abi["alignment"], offsets) != (32, 8, [0, 4, 8, 16, 20, 24]):
            raise SystemExit(f"Unexpected private toolchain ABI measurements: {abi!r}")
        if run([*prefix, "run", "examples/AbiProbe", "--release"], sdk, env) != "ABI calls passed\n":
            raise SystemExit("Private toolchain failed the native ABI calls")
        print("Verified host ABI measurements and scalar C calls with private LLVM-MinGW.")
    print("Verified checksum rejection, repeat installation and csxx new/run HelloWorld.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--with-llvm", action="store_true",
                        help="also test the Windows installer with its pinned LLVM-MinGW download")
    args = parser.parse_args()
    if args.with_llvm and not WINDOWS:
        parser.error("--with-llvm requires Windows x64")
    for private_llvm in ([False, True] if args.with_llvm else [False]):
        with TemporaryDirectory() as temp:
            verify(Path(temp), args.archive.resolve(), private_llvm)


if __name__ == "__main__":
    main()
