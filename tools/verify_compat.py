"""Compare the CSharpX subset with the .NET 10 SDK's C# 14 compiler."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
CASES = ROOT / "tests" / "compatibility"
EXE = ".exe" if os.name == "nt" else ""
COMPILER = ROOT / "target" / "debug" / f"csxx{EXE}"


def roslyn(root):
    # Invoke the SDK compiler directly. No project evaluation, package restore,
    # implicit usings, or compiler server is involved.
    installed = subprocess.check_output(["dotnet", "--list-sdks"], cwd=root, timeout=30,
                                        encoding="utf-8")
    sdks = re.findall(r"^10\.0\.(\d+) \[(.+)\]$", installed, re.MULTILINE)
    if not sdks:
        raise SystemExit("Install a stable .NET 10 SDK to run the compatibility suite.")
    patch, base = max(sdks, key=lambda sdk: int(sdk[0]))
    version = f"10.0.{patch}"
    compiler = Path(base) / version / "Roslyn" / "bincore" / "csc.dll"
    packs = Path(base).parent / "packs" / "Microsoft.NETCore.App.Ref"
    versions = [p for p in packs.glob("10.0.*") if re.fullmatch(r"10\.0\.\d+", p.name)
                and (p / "ref" / "net10.0").is_dir()]
    if not versions:
        raise SystemExit(f"Cannot find the net10.0 reference assemblies in {packs}")
    pack = max(versions, key=lambda p: int(p.name.split(".")[-1]))
    response = root / "refs.rsp"
    refs = sorted((pack / "ref" / "net10.0").glob("*.dll"))
    response.write_text("".join(f'-reference:"{dll}"\n' for dll in refs), encoding="utf-8")
    build = subprocess.check_output(["dotnet", compiler, "-version"], cwd=root, timeout=30,
                                    encoding="utf-8").strip()
    print(f".NET SDK {version}, Roslyn {build}, C# 14.0, reference pack {pack.name}")
    return ["dotnet", compiler, "-noconfig", "-nologo", "-nostdlib+", "-langversion:14.0",
            "-preferreduilang:en-US", "-utf8output", "-deterministic+", "-optimize+",
            "-target:exe", "-out:Program.dll", f"@{response}", "Program.cs"]


def compile_source(label, command, directory, error=None):
    result = subprocess.run(command, cwd=directory, capture_output=True, timeout=60)
    log = (result.stdout + result.stderr).decode("utf-8", errors="replace")
    codes = set(re.findall(r"\berror (CS(?:XX)?\d+):", log))
    expected = {error} if error else set()
    if result.returncode != (1 if error else 0) or codes != expected:
        raise ValueError(f"{label} expected {error or 'success'}, exit {result.returncode}\n{log}")


def run_program(label, command, directory, case, expected):
    result = subprocess.run([*command, *case.get("args", [])], cwd=directory, timeout=15,
                            input=case.get("stdin", "").encode(), capture_output=True)
    streams = (result.stdout, result.stderr)
    if os.name == "nt":
        streams = tuple(data.replace(b"\r\n", b"\n") for data in streams)
    actual = (result.returncode, *streams)
    if actual != expected:
        raise ValueError(f"{label} (exit, stdout, stderr) expected {expected!r}, got {actual!r}")
    return actual


def compare(root, source, group, case, csc, csxx):
    work = root / group / source.stem
    oracle = work / "roslyn"
    native = work / "native"
    oracle.mkdir(parents=True)
    native.mkdir()
    data = source.read_bytes()
    (oracle / "Program.cs").write_bytes(data)
    (native / "Program.csxx").write_bytes(data)

    compile_source("Roslyn", csc, oracle, case["roslyn"] if group == "reject" else None)
    if group != "match":
        compile_source("CSharpX", [csxx, "check", "Program.csxx"], native, case["csxx"])
    if group == "reject":
        return

    config = {"runtimeOptions": {"tfm": "net10.0", "framework": {
        "name": "Microsoft.NETCore.App", "version": "10.0.0"
    }}}
    # Use the same numeric spellings on hosts with different ICU defaults.
    config["runtimeOptions"]["configProperties"] = {"System.Globalization.Invariant": True}
    (oracle / "Program.runtimeconfig.json").write_text(json.dumps(config), encoding="utf-8")
    golden = (case.get("exit", 0), case["stdout"].encode(), case.get("stderr", "").encode())
    reference = run_program("Roslyn", ["dotnet", "Program.dll"], oracle, case, golden)
    if group == "unsupported":
        return
    for profile, flags in [("Debug", []), ("Release", ["--release"])]:
        label = f"CSharpX {profile}"
        compile_source(label, [csxx, "build", "Program.csxx", *flags], native)
        program = native / "bin" / profile / f"Program{EXE}"
        run_program(label, [program], native, case, reference)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=COMPILER, help="Path to a built csxx")
    csxx = parser.parse_args().compiler.resolve()
    if not csxx.is_file():
        raise SystemExit(f"Missing {csxx}. Run cargo build --locked or specify --compiler.")
    cases = json.loads((CASES / "cases.json").read_text(encoding="utf-8"))
    fixtures = {CASES / group / f"{name}.csxx" for group in cases for name in cases[group]}
    if set(cases) != {"match", "reject", "unsupported"} or fixtures != set(CASES.rglob("*.csxx")):
        raise SystemExit("The compatibility fixtures and cases.json disagree.")

    failed = 0
    with TemporaryDirectory(prefix="csxx-compat-") as directory:
        root = Path(directory)
        os.environ.update(DOTNET_CLI_HOME=directory, DOTNET_CLI_TELEMETRY_OPTOUT="1",
                          DOTNET_NOLOGO="1", DOTNET_GENERATE_ASPNET_CERTIFICATE="false",
                          CSXX_GC_STATS="0")
        try:
            csc = roslyn(root)
        except (OSError, subprocess.SubprocessError) as error:
            raise SystemExit(f"Cannot start the .NET 10 reference compiler: {error}") from error
        for group, entries in cases.items():
            for name, case in entries.items():
                source = CASES / group / f"{name}.csxx"
                try:
                    compare(root, source, group, case, csc, csxx)
                    print(f"PASS {group}/{name}")
                except (ValueError, OSError, subprocess.TimeoutExpired) as error:
                    failed += 1
                    print(f"FAIL {group}/{name} {error}")
    if failed:
        raise SystemExit(f"{failed} compatibility cases failed")
    print(f"{len(cases['match'])} matched programs (Debug and Release), "
          f"{len(cases['reject'])} shared rejections, "
          f"{len(cases['unsupported'])} documented gap(s)")


if __name__ == "__main__":
    main()
