"""Check synchronous and readiness-driven PostgreSQL I/O against a disposable server."""
import argparse
import ctypes
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]


def probe(compiler, fixture, expected, args):
    with TemporaryDirectory(prefix="CSharpX PostgreSQL ") as folder:
        work = Path(folder)
        source = work / "Probe.csxx"
        shutil.copyfile(ROOT / "tests/native" / fixture, source)
        for profile, options in [("Debug", []), ("Release", ["--release"])]:
            subprocess.run([compiler, "build", source, *options], cwd=work, timeout=120, check=True)
            exe = work / "bin" / profile / ("Probe.exe" if os.name == "nt" else "Probe")
            for stress, workers in [("0", "1"), ("1", "4")]:
                env = dict(os.environ, CSXX_WORKERS=workers, CSXX_GC_STRESS=stress, CSXX_GC_STATS="0")
                run = subprocess.run([exe, *args], cwd=work, env=env, capture_output=True, text=True, timeout=60)
                if run.returncode or run.stdout != expected or run.stderr:
                    raise RuntimeError(f"{fixture} {profile} stress={stress} failed "
                                       f"with exit {run.returncode}: {run.stdout!r} {run.stderr!r}")


def verify(compiler):
    compiler = compiler.resolve(strict=True)
    probe(compiler, "postgres.csxx", "postgres OK\n", [])
    # This capability depends on the client library, not the database server.
    path = os.environ.get("CSXX_LIBPQ")
    cancel = bool(path and hasattr(ctypes.CDLL(path), "PQcancelStart"))
    probe(compiler, "postgres_async.csxx", "postgres async OK\n", ["check-cancel"] if cancel else [])
    print("Verified PostgreSQL parameters, SQLSTATE, transactions, async I/O, pool waits, "
          f"cancellation and recovery. Server-side cancel checked: {cancel}.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    args = parser.parse_args()
    verify(args.compiler)
