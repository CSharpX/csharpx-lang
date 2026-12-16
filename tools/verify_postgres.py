"""Compile the PostgreSQL fixture and check independent leases, cleanup and transactions."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]


def verify(compiler):
    compiler = compiler.resolve(strict=True)
    with TemporaryDirectory(prefix="CSharpX PostgreSQL ") as folder:
        work = Path(folder)
        source = work / "Probe.csxx"
        shutil.copyfile(ROOT / "tests/native/postgres.csxx", source)
        for profile, options in [("Debug", []), ("Release", ["--release"])]:
            subprocess.run([compiler, "build", source, *options], cwd=work, timeout=120, check=True)
            exe = work / "bin" / profile / ("Probe.exe" if os.name == "nt" else "Probe")
            for stress, workers in [("0", "1"), ("1", "4")]:
                env = dict(os.environ, CSXX_WORKERS=workers, CSXX_GC_STRESS=stress, CSXX_GC_STATS="0")
                run = subprocess.run([exe], cwd=work, env=env, capture_output=True, text=True, timeout=60)
                if run.returncode or run.stdout != "postgres OK\n" or run.stderr:
                    raise RuntimeError(f"PostgreSQL probe {profile} stress={stress} failed "
                                       f"with exit {run.returncode}: {run.stdout!r} {run.stderr!r}")
    print("Verified PostgreSQL parameters, SQLSTATE, pool reuse, limits and transaction recovery.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    args = parser.parse_args()
    verify(args.compiler)
