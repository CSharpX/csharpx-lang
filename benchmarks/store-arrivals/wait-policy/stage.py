"""Prepare the paired StoreApi experiment from a local checkout and SDK."""

import argparse
from hashlib import sha256
import os
from pathlib import Path
import shutil


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TRIAL_SHA256 = "d758adacdf724e5f5a21ec8db23a967ddee4ef97292eb5a661a08c845e4c6228"
COMPILER = Path("bin") / ("csxx.exe" if os.name == "nt" else "csxx")
PROGRAM = "examples/StoreApi/Program.csxx"
ARGUMENT = b"replies.Writer, maintenance, steadyWait);"
INPUTS = (
    "benchmarks/analyze_store_tail.py",
    "benchmarks/backend_soak.py",
    "benchmarks/store_api.py",
    "benchmarks/store_arrivals.py",
    "benchmarks/store_compare.py",
    "benchmarks/store_crud_gate.py",
    "benchmarks/store_series.py",
    "benchmarks/test_store_recovery.py",
    "tools/verify_soak.py",
    "tools/verify_store_api.py",
    "examples/CSharpX.Routing/CSharpX.Routing.csxxproj",
    "examples/CSharpX.Routing/RouteNext.csxx",
    "examples/CSharpX.Routing/RouteRequest.csxx",
    "examples/CSharpX.Routing/RouteResult.csxx",
    "examples/CSharpX.Routing/RouteServer.csxx",
    "examples/CSharpX.Routing/Router.csxx",
    "examples/StoreApi/Notes.csxx",
    "examples/StoreApi/StoreApi.csxxproj",
    PROGRAM,
)


def stage(sdk, output):
    compiler = sdk / COMPILER
    if not compiler.is_file() or not os.access(compiler, os.X_OK):
        raise ValueError(f"Expected an executable at {compiler}")
    if output.resolve().is_relative_to(sdk.resolve()):
        raise ValueError("Choose a new directory outside the SDK")
    trial = (HERE / "trial.py").read_bytes()
    if sha256(trial).hexdigest() != TRIAL_SHA256:
        raise ValueError("Frozen trial.py has changed")

    # Read once so a concurrent checkout change cannot skew the two arms.
    inputs = {name: (ROOT / name).read_bytes() for name in sorted(INPUTS)}
    if inputs[PROGRAM].count(ARGUMENT) != 1:
        raise ValueError("Expected exactly one writer wait argument in Program.csxx")
    candidate = inputs[PROGRAM].replace(ARGUMENT, b"replies.Writer, maintenance, true);")

    output.mkdir()
    for folder in ("data", "temp", "sdk/bin"):
        (output / folder).mkdir(parents=True)
    shutil.copy2(compiler, output / "sdk" / COMPILER)
    digest = sha256()
    for name, data in inputs.items():
        digest.update(b"control/" + name.encode() + b"\0" + sha256(data).digest())
        for arm in ("control", "src"):
            target = output / arm / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(candidate if arm == "src" and name == PROGRAM else data)
    (output / "trial.py").write_bytes(trial)
    return digest.hexdigest()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, required=True, help="Trusted unpacked SDK root")
    parser.add_argument("--output", type=Path, required=True, help="New directory on the test volume")
    args = parser.parse_args()
    try:
        print("Control inputs SHA-256", stage(args.sdk, args.output))
    except (ValueError, OSError) as exc:
        parser.error(str(exc))
