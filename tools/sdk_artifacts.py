"""Read local, trusted CSharpX SDKs and editor packages for native release checks."""

from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import stat
import subprocess
import sys
from tempfile import NamedTemporaryFile
from zipfile import ZipFile

from package_managers import TARGETS


ROOT = Path(__file__).resolve().parents[1]
EXE = ".exe" if os.name == "nt" else ""
HOSTS = {
    ("linux", "x86_64"): "x86_64-unknown-linux-gnu",
    ("win32", "amd64"): "x86_64-pc-windows-msvc",
    ("darwin", "x86_64"): "x86_64-apple-darwin",
    ("darwin", "arm64"): "aarch64-apple-darwin",
}
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+(?:-(?:alpha|beta|rc)\.[0-9]+)?"


def require(value, message):
    if not value:
        raise ValueError(message)


def host():
    key = (sys.platform, platform.machine().lower())
    require(key in HOSTS, f"Unsupported native release host {key}")
    if sys.platform == "darwin":
        translated = subprocess.run(["sysctl", "-in", "sysctl.proc_translated"],
                                    capture_output=True, text=True, timeout=10)
        require(translated.stdout.strip() != "1", "Run with a native Python interpreter outside Rosetta")
    return HOSTS[key]


def digest(path):
    state = hashlib.sha256()
    with Path(path).open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            state.update(chunk)
    return state.hexdigest()


def verify_architecture(binary, triple):
    """Check the SDK executable itself before running it or staging downloads."""
    if triple == TARGETS["windows"]:
        offset = int.from_bytes(binary[60:64], "little")
        valid = binary.startswith(b"MZ") and binary[offset:offset + 6] == b"PE\0\0\x64\x86"
    elif triple == TARGETS["linux"]:
        valid = binary.startswith(b"\x7fELF\x02\x01") and binary[18:20] == b"\x3e\0"
    else:
        require(triple in (TARGETS["mac_arm"], TARGETS["mac_intel"]), "Unknown release CPU")
        cpu = b"\x0c" if triple == TARGETS["mac_arm"] else b"\x07"
        valid = binary.startswith(b"\xcf\xfa\xed\xfe" + cpu + b"\0\0\x01")
    require(valid, f"Expected a native executable for {triple}")


def write_json(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile("w", dir=path.parent, delete=False, encoding="utf-8") as out:
        json.dump(data, out, indent=2, sort_keys=True, allow_nan=False)
        out.write("\n")
    Path(out.name).replace(path)


def clean_env(home):
    home.mkdir(parents=True, exist_ok=True)
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("CSXX_")}
    env.update(HOME=str(home), USERPROFILE=str(home), LOCALAPPDATA=str(home),
               XDG_CACHE_HOME=str(home / ".cache"), CSXX_CACHE_DIR=str(home / "cache"),
               NO_PROXY="127.0.0.1,localhost", no_proxy="127.0.0.1,localhost")
    return env


def extract(archive, folder):
    """Extract into a new directory. The caller authenticates archives before use."""
    seen = set()
    with ZipFile(archive) as package:
        # ZipInfo normalizes backslashes on Windows and truncates names at NUL.
        # Check the stored names before extracting even the first file.
        for entry in package.infolist():
            name = entry.orig_filename
            key = name.removesuffix("/")
            parts = key.split("/")
            require(name == entry.filename and all(s and s == s.rstrip(". ") for s in parts)
                    and not any(c in name for c in ':<>|"?*')
                    and "\\" not in name and not PurePosixPath(name).is_absolute()
                    and not stat.S_ISLNK(entry.external_attr >> 16)
                    and key.casefold() not in seen, f"Invalid archive entry {name!r}")
            seen.add(key.casefold())
        folder.mkdir(parents=True)
        for entry in package.infolist():
            dest = Path(package.extract(entry, folder))
            if entry.external_attr >> 16 & 0o111 and not entry.is_dir():
                dest.chmod(0o755)


@dataclass(frozen=True)
class SDK:
    root: Path
    version: str
    archive: Path

    @property
    def compiler(self):
        return self.root / "bin" / ("csxx" + EXE)

    def identity(self):
        return {"version": self.version, "file": self.archive.name,
                "sha256": digest(self.archive), "compiler_sha256": digest(self.compiler)}


def unpack_sdk(archive, folder):
    archive = Path(archive).resolve()
    pattern = rf"csharpx-sdk-({VERSION})-{re.escape(host())}\.zip"
    match = re.fullmatch(pattern, archive.name)
    require(match, f"Expected one {host()} SDK, received {archive.name}")
    extract(archive, folder)
    sdk = SDK(folder / archive.stem, match[1], archive)
    require(sdk.compiler.is_file() and (sdk.root / "examples").is_dir(), "Incomplete SDK")
    verify_architecture(sdk.compiler.read_bytes(), host())
    version = subprocess.check_output([sdk.compiler, "--version"], text=True, timeout=15).strip()
    require(version == "csxx " + sdk.version, f"Unexpected SDK version {version}")
    return sdk


def unpack_editor(archive, folder, version):
    extract(archive, folder)
    server = folder / "extension/server.js"
    manifest = json.loads((folder / "extension/package.json").read_bytes())
    require(server.is_file() and manifest["name"] == "csharpx"
            and manifest["version"] == version.split("-")[0], f"Mismatched editor {archive}")
    return server
