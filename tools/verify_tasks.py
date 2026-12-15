"""Test isolated native task heaps on Linux and macOS without a network service."""

import argparse
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sanitize", choices=["address", "thread"],
                        help="Run AddressSanitizer with UBSan, or run ThreadSanitizer")
    args = parser.parse_args()
    source = Path(__file__).resolve().parents[1] / "tests" / "native" / "tasks.c"
    flags = ["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-O1", "-g", "-pthread"]
    if args.sanitize:
        checks = "address,undefined" if args.sanitize == "address" else "thread"
        flags.extend([f"-fsanitize={checks}", "-fno-sanitize-recover=all"])
    env = dict(os.environ, CSXX_GC_STRESS="1", CSXX_GC_STATS="0")
    with TemporaryDirectory(prefix="csxx-tasks-") as directory:
        binary = Path(directory) / "tasks"
        subprocess.run([os.environ.get("CSXX_CLANG", "clang"), *flags, source, "-lm", "-o", binary],
                       check=True, timeout=60)
        out = subprocess.check_output([binary], env=env, timeout=60)
        if out != b"finished\n" * 8:
            raise SystemExit(f"Missing or interleaved worker output at exit: {out!r}")
        failed = subprocess.run([binary, "fatal"], env=env, capture_output=True, timeout=15)
        if failed.returncode != 1 or failed.stderr != b"CSharpX runtime error: negative sleep duration\n":
            raise SystemExit(f"Unexpected worker failure: {failed!r}")
    print("Native task checks passed")


if __name__ == "__main__":
    main()
