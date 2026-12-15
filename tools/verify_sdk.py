"""Smoke-test the host SDK directly from the ZIP created by package_sdk.py."""

import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from verify_apps import verify_apps

SDK_DIR = Path(__file__).resolve().parents[1] / "target" / "sdk"


def verify_payments(root, run):
    project = "examples/Payments"
    expected = (
        "Paid 12, fee 1\nWallet balance = 37 credits\n"
        "Declined 40: Insufficient balance\nWallet balance = 37 credits\n"
        "Paid 5, fee 1\nWallet balance = 31 credits\nCollected = 17\n"
    )
    run("run", project, expected=expected)
    run("run", project, "--release", expected=expected)
    run("test", project, expected="PASS PaymentTests.TestSuccess\nPASS PaymentTests.TestDeclined\n")
    rows = json.loads(run("symbols", project))
    symbols = {(s["owner"], s["name"]): s for s in rows}
    charge = symbols["PaymentMethod", "Charge"]
    source = Path(charge["file"])
    if not source.is_absolute() or not source.samefile(root / project / "Methods.csxx"):
        raise SystemExit(f"PaymentMethod.Charge points outside the extracted SDK: {source}")
    if not (symbols["", "PaymentMethod"]["abstract"]
            and symbols["", "Wallet"]["sealed"]
            and symbols["", "Wallet"]["interfaces"] == ["PaymentMethod"]
            and symbols["", "PaymentException"]["interfaces"] == ["Exception"]
            and symbols["PaymentMethod", "PaymentMethod"]["access"] == "protected"
            and symbols["PaymentMethod", "Balance"]["setter"] == "protected"
            and symbols["PaymentMethod", "Fee"]["dispatch"] == "abstract"
            and symbols["PaymentMethod", "Describe"]["dispatch"] == "virtual"
            and symbols["Wallet", "Fee"]["dispatch"] == "override"
            and symbols["Wallet", "Describe"]["dispatch"] == "override"
            and [p["type"] for p in charge["params"]] == ["int", "ref int", "out int"]):
        raise SystemExit("Unexpected Payments declarations in compiler symbol table")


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
    run("run", "examples/Json", expected='{"project":"CSharpX","completed":2,"total":3}\n')
    run("run", "examples/Async", expected='{"first":12,"second":6,"total":18}\n')
    (root / "in.json").write_text("[1,2147483647]", encoding="utf-8")
    (root / "out.json").write_text("[-7,-8]", encoding="utf-8")
    run("run", "examples/Async", "--release", "--", "in.json", "out.json",
        expected='{"first":2147483648,"second":-15,"total":2147483633}\n')
    verify_payments(root, run)
    verify_apps(root, run)
    run("run", "examples/Collections", expected="coffee = 2\ntea = 1\nTotal = 3\n")
    run("run", "examples/Collections", "--release", "--", "tea", "iced coffee", "tea", "milk",
        expected="tea = 2\niced coffee = 1\nmilk = 1\nTotal = 4\n")
    run("test", "examples/Collections", expected="PASS OrderTests.TestRemove\n"
        "PASS OrderTests.TestRestock\n")
    signatures = json.loads(run("symbols", "examples/Collections"))
    if sorted(len(s["params"]) for s in signatures if s["owner"] == "Report" and s["name"] == "Print") != [1, 2]:
        raise SystemExit("Missing Report.Print overloads")
    stock = "coffee = 5\n--- Stock ---\ncoffee = 8\nSame object: True\n"
    run("run", "examples/Objects", expected=stock)
    run("run", "examples/Objects", "--release", expected=stock)
    run("test", "examples/Objects/Store",
        expected="PASS Demo.Store.StoreTests.TestSharedReference\n"
                 "PASS Demo.Store.StoreTests.TestDescriptions\n")
    declarations = json.loads(run("symbols", "examples/Objects"))
    store = {(s["owner"], s["name"]): s for s in declarations if s["namespace"] == "Demo.Store"}
    if not (store["", "IDescription"]["kind"] == "interface"
            and store["IDescription", "Describe"]["instance"]
            and store["Counter", "Counter"]["kind"] == "constructor"
            and store["Counter", "Count"]["setter"] == "private"
            and store["Box", "Value"]["type"] == "T"):
        raise SystemExit("Missing object declarations in compiler symbol table")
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
