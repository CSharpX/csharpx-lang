"""Console script entry point for `csxx` installed via pip, pipx, or uv tool."""

from __future__ import annotations

import hashlib
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import sys
from tempfile import TemporaryDirectory
import urllib.request
from zipfile import ZipFile

from . import REPOSITORY, SDK_VERSION, bundled_sdk_root


def _host_triple() -> str:
    system = platform.system().lower()
    machine = platform.machine().lower()
    if system == "darwin":
        if machine in ("arm64", "aarch64"):
            return "aarch64-apple-darwin"
        if machine in ("x86_64", "amd64"):
            return "x86_64-apple-darwin"
    elif system == "linux":
        if machine in ("x86_64", "amd64"):
            return "x86_64-unknown-linux-gnu"
    elif system == "windows":
        if machine in ("x86_64", "amd64"):
            return "x86_64-pc-windows-msvc"
    raise RuntimeError(
        f"Prebuilt CSharpX SDK binary is not available for {system}/{machine}; "
        f"build from source at {REPOSITORY}"
    )


def _cache_root() -> Path:
    override = os.environ.get("CSXX_PYPI_CACHE")
    if override:
        return Path(override)
    if os.name == "nt":
        local = os.environ.get("LOCALAPPDATA")
        base = Path(local) if local else (Path.home() / "AppData" / "Local")
        return base / "CSharpX" / f"pypi-{SDK_VERSION}"
    return Path.home() / ".csharpx" / f"pypi-{SDK_VERSION}"


def _download_bytes(url: str) -> bytes:
    if not url.startswith("https://"):
        raise ValueError(f"Refusing non-HTTPS SDK URL: {url}")
    req = urllib.request.Request(url, headers={"User-Agent": f"csharpx-pypi/{SDK_VERSION}"})
    with urllib.request.urlopen(req, timeout=120) as resp:
        return resp.read()


def _bootstrap_sdk() -> Path:
    exe_name = "csxx.exe" if os.name == "nt" else "csxx"
    install_dir = _cache_root()
    binary = install_dir / "bin" / exe_name
    if binary.is_file():
        return binary

    triple = _host_triple()
    archive_name = f"csharpx-sdk-{SDK_VERSION}-{triple}.zip"
    base_url = f"{REPOSITORY}/releases/download/v{SDK_VERSION}"
    sys.stderr.write(f"csharpx: bootstrapping verified SDK v{SDK_VERSION} ({triple})...\n")
    sums_text = _download_bytes(f"{base_url}/SHA256SUMS").decode("utf-8")
    matches = re.findall(
        rf"^([0-9a-fA-F]{{64}}) [ *]{re.escape(archive_name)}$", sums_text, re.M
    )
    if len(matches) != 1:
        raise RuntimeError(f"Missing unique SHA-256 entry for {archive_name} in SHA256SUMS")
    expected = matches[0].lower()

    payload = _download_bytes(f"{base_url}/{archive_name}")
    actual = hashlib.sha256(payload).hexdigest()
    if actual != expected:
        raise RuntimeError(
            f"SHA-256 mismatch for {archive_name}: expected {expected}, got {actual}"
        )

    install_dir.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=install_dir.parent, prefix=".csharpx-stage-") as tmp:
        tmp_path = Path(tmp)
        zip_path = tmp_path / archive_name
        zip_path.write_bytes(payload)
        extracted = tmp_path / "out"
        with ZipFile(zip_path) as zf:
            stem = f"csharpx-sdk-{SDK_VERSION}-{triple}"
            for member in zf.namelist():
                if not member.startswith(f"{stem}/") or ".." in member.split("/"):
                    raise RuntimeError(f"Unexpected entry in SDK archive: {member}")
            zf.extractall(extracted)
        staged_root = extracted / stem
        staged_bin = staged_root / "bin" / exe_name
        if not staged_bin.is_file():
            raise RuntimeError(f"Extracted SDK missing {staged_bin}")
        if os.name != "nt":
            staged_bin.chmod(staged_bin.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        if not binary.is_file():
            if install_dir.exists():
                shutil.rmtree(install_dir)
            staged_root.rename(install_dir)
    return binary


def locate_binary() -> Path:
    exe_name = "csxx.exe" if os.name == "nt" else "csxx"
    bundled = bundled_sdk_root()
    if bundled is not None:
        binary = bundled / "bin" / exe_name
        if os.name != "nt" and not os.access(binary, os.X_OK):
            binary.chmod(binary.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        return binary
    return _bootstrap_sdk()


def main(argv: list[str] | None = None) -> int:
    args = list(sys.argv[1:] if argv is None else argv)
    try:
        binary = locate_binary()
    except Exception as exc:  # pragma: no cover - CLI error boundary
        sys.stderr.write(f"csxx (pip launcher): {exc}\n")
        return 1
    if os.name != "nt":
        os.execv(str(binary), [str(binary), *args])
    completed = subprocess.run([str(binary), *args])
    return completed.returncode
