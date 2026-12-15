"""Smoke-test the host SDK directly from the ZIP created by package_sdk.py."""

import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from zipfile import ZipFile

SDK_DIR = Path(__file__).resolve().parents[1] / "target" / "sdk"


def verify(root):
    compiler = root / "bin" / ("csxx.exe" if os.name == "nt" else "csxx")

    def run(*args, expected=None, stdin=""):
        result = subprocess.run(
            [compiler, *args], cwd=root, input=stdin, stdout=subprocess.PIPE,
            encoding="utf-8", check=True, timeout=120,
        )
        if expected is not None and result.stdout != expected:
            raise SystemExit(f"{args!r}: expected {expected!r}, got {result.stdout!r}")
        return result.stdout

    print(run("doctor"), end="")
    greeting = "Hello, CSharpX!\n"
    run("run", "examples/Hello", expected=greeting)
    run("run", "examples/Primes", "--release", expected="78498\n")
    run("test", "examples/Measure/Geometry",
        expected="PASS Geometry.TestDistance\nPASS Geometry.TestOrigin\n")
    report = root / "distance \u2605.txt"
    run("run", "examples/Measure", "--", report.name, stdin="3\n4\n",
        expected="X coordinate: Y coordinate: Distance from origin: 5\n")
    if report.read_bytes() != b"Distance from origin: 5\n":
        raise SystemExit("Unexpected UTF-8 report contents")
    run("run", "examples/Native", expected="6\n")
    run("run", "examples/Memory", expected="42\n")
    inventory = "tea = 3\ncoffee = 5\nTotal = 8\n"
    run("run", "examples/Catalog", expected=inventory)
    run("test", "examples/Catalog/Collections",
        expected="PASS Demo.Collections.Entries.TestCopy\n")
    run("pack", "examples/Catalog/Collections", "--version", "1.0.0")
    name = "Demo.Collections.1.0.0.csxxpkg"
    if (root / "examples/Catalog/Collections/bin/packages" / name).read_bytes() != (
            root / "examples/Packages" / name).read_bytes():
        raise SystemExit("Packaged sources do not match Catalog")
    run("new", "Consumer")
    run("add", "examples/Packages/" + name, "--project", "Consumer")
    (root / "Consumer/Program.csxx").write_bytes((root / "examples/Catalog/Program.csxx").read_bytes())
    (root / "Consumer/obj").rename(root / "before-restore")
    run("restore", "Consumer")
    run("run", "Consumer", "--release", expected=inventory)
    symbols = json.loads(run("symbols", "Consumer"))
    if not any(s["name"] == "Value" and s["owner"] == "Entry" and
               s["namespace"] == "Demo.Collections" for s in symbols):
        raise SystemExit("Missing package field in compiler symbol table")
    run("new", "--lib", "MathKit")
    run("test", "MathKit", expected="PASS MathKitLibrary.TestAdd\n")
    run("new", "Sample App")
    run("run", "Sample App", expected=greeting)
    run("add", "MathKit/MathKit.csxxproj", "--project", "Sample App")
    (root / "Sample App/Program.csxx").write_text(
        "System.Console.WriteLine(MathKitLibrary.Add(19, 23));\n", encoding="utf-8")
    run("run", "Sample App", expected="42\n")


def main():
    version = subprocess.check_output(
        [SDK_DIR.parent / "release" / ("csxx.exe" if os.name == "nt" else "csxx"), "--version"],
        encoding="utf-8",
    ).strip().split()[1]
    host = next(line[6:] for line in subprocess.check_output(
        ["rustc", "-vV"], encoding="utf-8").splitlines() if line.startswith("host: "))
    archive = SDK_DIR / f"csharpx-sdk-{version}-{host}.zip"
    with TemporaryDirectory(prefix="csxx-sdk-") as directory:
        with ZipFile(archive) as sdk:
            for entry in sdk.infolist():
                path = Path(sdk.extract(entry, directory))
                # Python's ZIP extractor omits the executable bit on Unix.
                if os.name != "nt" and not entry.is_dir():
                    path.chmod((entry.external_attr >> 16) & 0o777)
        verify(Path(directory) / archive.stem)
    print(f"Verified {archive.name}")


if __name__ == "__main__":
    main()
