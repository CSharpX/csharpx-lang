"""Build PEP 427 platform wheels and a PEP 625 sdist from verified CSharpX SDK archives."""

from __future__ import annotations

import argparse
import base64
from gzip import GzipFile
from hashlib import sha256
import io
from pathlib import Path
import tarfile
from zipfile import BadZipFile, ZIP_DEFLATED, ZipFile, ZipInfo

import package_managers as packages

PYPI_DIR = packages.ROOT / "packaging/pypi"
EPOCH_ZIP_TIME = (2026, 1, 1, 0, 0, 0)
EPOCH_TAR_TIME = 1767225600


def _urlsafe_sha256(data: bytes) -> str:
    digest = sha256(data).digest()
    return base64.urlsafe_b64encode(digest).rstrip(b"=").decode("ascii")


def _package_sources(sdk_ver: str, py_ver: str) -> dict[str, bytes]:
    readme = (PYPI_DIR / "README.md").read_bytes()
    license_bytes = (packages.ROOT / "LICENSE").read_bytes()
    init_py = (
        '"""CSharpX Python distribution providing the `csxx` compiler and SDK."""\n\n'
        "from __future__ import annotations\n"
        "import os\n"
        "from pathlib import Path\n\n"
        f'__version__ = "{py_ver}"\n'
        f'SDK_VERSION = "{sdk_ver}"\n'
        f'REPOSITORY = "{packages.REPOSITORY}"\n\n\n'
        "def bundled_sdk_root() -> Path | None:\n"
        '    """Return the SDK directory bundled inside a platform wheel, if present."""\n'
        '    root = Path(__file__).resolve().parent / "sdk"\n'
        '    exe = "csxx.exe" if os.name == "nt" else "csxx"\n'
        '    if (root / "bin" / exe).is_file():\n'
        "        return root\n"
        "    return None\n"
    ).encode("utf-8")
    main_py = (PYPI_DIR / "csharpx/__main__.py").read_bytes()
    cli_py = (PYPI_DIR / "csharpx/cli.py").read_bytes()
    return {
        "README.md": readme,
        "LICENSE": license_bytes,
        "csharpx/__init__.py": init_py,
        "csharpx/__main__.py": main_py,
        "csharpx/cli.py": cli_py,
    }


def _metadata_bytes(py_ver: str, readme_text: str) -> bytes:
    if "a" in py_ver:
        dev_status = "Development Status :: 3 - Alpha"
    elif "b" in py_ver or "rc" in py_ver:
        dev_status = "Development Status :: 4 - Beta"
    else:
        dev_status = "Development Status :: 5 - Production/Stable"
    header = "\n".join([
        "Metadata-Version: 2.1",
        "Name: csharpx",
        f"Version: {py_ver}",
        "Summary: Direct-to-LLVM native AOT compiler and SDK for the CSharpX systems language (csxx CLI)",
        "Home-page: https://csharpx.org",
        "Author: CSharpX Contributors",
        "License: MIT",
        "Project-URL: Homepage, https://csharpx.org",
        "Project-URL: Documentation, https://csharpx.org/guides/",
        "Project-URL: Downloads, https://csharpx.org/download/",
        f"Project-URL: Repository, {packages.REPOSITORY}",
        "Keywords: csharpx,csharp,compiler,llvm,aot,systems-programming",
        f"Classifier: {dev_status}",
        "Classifier: Environment :: Console",
        "Classifier: Intended Audience :: Developers",
        "Classifier: License :: OSI Approved :: MIT License",
        "Classifier: Operating System :: MacOS",
        "Classifier: Operating System :: POSIX :: Linux",
        "Classifier: Operating System :: Microsoft :: Windows",
        "Classifier: Programming Language :: C#",
        "Classifier: Programming Language :: Python :: 3",
        "Classifier: Topic :: Software Development :: Compilers",
        "Requires-Python: >=3.9",
        "Description-Content-Type: text/markdown",
        "",
        readme_text.strip(),
        "",
    ])
    return header.encode("utf-8")


def _write_zip_entry(zf: ZipFile, arcname: str, payload: bytes, executable: bool = False) -> tuple[str, str, int]:
    info = ZipInfo(arcname, date_time=EPOCH_ZIP_TIME)
    info.create_system = 3
    mode = 0o100755 if executable else 0o100644
    info.external_attr = mode << 16
    info.compress_type = ZIP_DEFLATED
    zf.writestr(info, payload)
    return (arcname, f"sha256={_urlsafe_sha256(payload)}", len(payload))


def build_wheel(sdk_zip: Path, key: str, output_dir: Path, ver: str | None = None) -> Path:
    sdk_ver = ver or packages.version()
    py_ver = packages.pep440_version(sdk_ver)
    packages.check_archive(sdk_zip, key)

    wheel_tag = packages.WHEEL_TAGS[key]
    wheel_path = output_dir / packages.wheel_name(key, sdk_ver)
    output_dir.mkdir(parents=True, exist_ok=True)

    sources = _package_sources(sdk_ver, py_ver)
    dist_info = f"csharpx-{py_ver}.dist-info"
    exe_name = "csxx.exe" if key == "windows" else "csxx"
    sdk_prefix = f"{sdk_zip.stem}/"

    records: list[tuple[str, str, int]] = []
    with ZipFile(wheel_path, "w") as out, ZipFile(sdk_zip, "r") as src:
        for rel in ("csharpx/__init__.py", "csharpx/__main__.py", "csharpx/cli.py"):
            records.append(_write_zip_entry(out, rel, sources[rel]))

        for member in sorted(src.namelist()):
            if member.endswith("/"):
                continue
            rel = member.removeprefix(sdk_prefix)
            keep = (
                rel == f"bin/{exe_name}"
                or rel in ("LICENSE", "README.md", "Cargo.lock")
                or rel.startswith(("stdlib/", "formal/", "examples/Hello/"))
            )
            if not keep:
                continue
            data = src.read(member)
            is_exe = rel == f"bin/{exe_name}"
            records.append(_write_zip_entry(out, f"csharpx/sdk/{rel}", data, executable=is_exe))

        metadata = _metadata_bytes(py_ver, sources["README.md"].decode("utf-8"))
        wheel_meta = "\n".join([
            "Wheel-Version: 1.0",
            "Generator: csharpx-package-pypi",
            "Root-Is-Purelib: false",
            f"Tag: py3-none-{wheel_tag}",
            "",
        ]).encode("utf-8")
        entry_points = b"[console_scripts]\ncsxx = csharpx.cli:main\n"

        records.append(_write_zip_entry(out, f"{dist_info}/METADATA", metadata))
        records.append(_write_zip_entry(out, f"{dist_info}/WHEEL", wheel_meta))
        records.append(_write_zip_entry(out, f"{dist_info}/entry_points.txt", entry_points))
        records.append(_write_zip_entry(out, f"{dist_info}/LICENSE", sources["LICENSE"]))

        record_name = f"{dist_info}/RECORD"
        lines = [f"{name},{digest},{size}" for name, digest, size in records]
        lines.append(f"{record_name},,")
        record_bytes = ("\n".join(lines) + "\n").encode("utf-8")
        _write_zip_entry(out, record_name, record_bytes)

    return wheel_path


def build_sdist(output_dir: Path, ver: str | None = None) -> Path:
    sdk_ver = ver or packages.version()
    py_ver = packages.pep440_version(sdk_ver)
    output_dir.mkdir(parents=True, exist_ok=True)
    sdist_path = output_dir / packages.sdist_name(sdk_ver)
    prefix = f"csharpx-{py_ver}"

    sources = _package_sources(sdk_ver, py_ver)
    pyproject = (PYPI_DIR / "pyproject.toml").read_text(encoding="utf-8")
    pyproject = __import__("re").sub(
        r'^version\s*=\s*"[^"]+"', f'version = "{py_ver}"', pyproject, count=1, flags=__import__("re").M
    ).encode("utf-8")
    pkg_info = _metadata_bytes(py_ver, sources["README.md"].decode("utf-8"))

    entries = {
        f"{prefix}/PKG-INFO": pkg_info,
        f"{prefix}/pyproject.toml": pyproject,
        f"{prefix}/README.md": sources["README.md"],
        f"{prefix}/LICENSE": sources["LICENSE"],
        f"{prefix}/csharpx/__init__.py": sources["csharpx/__init__.py"],
        f"{prefix}/csharpx/__main__.py": sources["csharpx/__main__.py"],
        f"{prefix}/csharpx/cli.py": sources["csharpx/cli.py"],
    }

    # tar entry timestamps alone do not fix the gzip header's creation time.
    with sdist_path.open("wb") as raw, \
            GzipFile(filename="", fileobj=raw, mode="wb", mtime=EPOCH_TAR_TIME) as stream, \
            tarfile.open(fileobj=stream, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for name, payload in sorted(entries.items()):
            info = tarfile.TarInfo(name=name)
            info.size = len(payload)
            info.mtime = EPOCH_TAR_TIME
            info.mode = 0o644
            info.uid = 0
            info.gid = 0
            info.uname = "root"
            info.gname = "root"
            tar.addfile(info, io.BytesIO(payload))

    return sdist_path


def check_wheel(tested: Path, generated: Path) -> None:
    """Allow different DEFLATE encoders while binding every file and mode to the SDK."""
    with ZipFile(tested) as src, ZipFile(generated) as ref:
        if src.namelist() != ref.namelist() or src.comment:
            raise ValueError(f"Unexpected wheel entries in {tested}")
        for name in ref.namelist():
            entry, expected = src.getinfo(name), ref.getinfo(name)
            if (entry.extra or entry.comment or entry.file_size != expected.file_size
                    or entry.external_attr != expected.external_attr or entry.create_system != expected.create_system
                    or src.read(entry) != ref.read(expected)):
                raise ValueError(f"Unexpected wheel payload {tested.name}/{name}")


def generate(assets: Path, output_dir: Path) -> list[Path]:
    built = [build_wheel(assets / packages.sdk_name(key), key, output_dir) for key in packages.TARGETS]
    built.append(build_sdist(output_dir))
    return built


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--assets", type=Path, help="directory containing all four verified SDK ZIPs")
    mode.add_argument("--single-sdk", type=Path, help="build one host wheel + sdist from a single SDK ZIP")
    parser.add_argument("--host", choices=tuple(packages.TARGETS), help="target key for --single-sdk")
    parser.add_argument("--output", type=Path, default=packages.ROOT / "target/pypi")
    args = parser.parse_args()
    try:
        if args.single_sdk:
            if not args.host:
                parser.error("--single-sdk requires --host")
            paths = [build_wheel(args.single_sdk, args.host, args.output), build_sdist(args.output)]
        else:
            paths = generate(args.assets, args.output)
        for p in paths:
            print(p)
    except (OSError, ValueError, BadZipFile) as err:
        parser.error(str(err))


if __name__ == "__main__":
    main()
