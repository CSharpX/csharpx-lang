"""Smoke-test the host SDK directly from the ZIP created by package_sdk.py."""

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
    run("new", "--lib", "MathKit")
    run("test", "MathKit", expected="PASS MathKitLibrary.TestAdd\n")
    run("new", "Sample App")
    run("run", "Sample App", expected=greeting)
    run("add", "MathKit/MathKit.csxxproj", "--project", "Sample App")
    (root / "Sample App/Program.csxx").write_text(
        "System.Console.WriteLine(MathKitLibrary.Add(19, 23));\n", encoding="utf-8")
    run("run", "Sample App", expected="42\n")


def main():
    archives = list(SDK_DIR.glob("*.zip"))
    if len(archives) != 1:
        raise SystemExit(f"Expected one SDK ZIP in {SDK_DIR}, found {len(archives)}")
    archive = archives[0]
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
