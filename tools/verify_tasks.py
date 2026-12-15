"""Check native heaps, task isolation and listener ownership on Linux and macOS."""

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
    sources = Path(__file__).resolve().parents[1] / "tests" / "native"
    flags = ["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-O1", "-g", "-pthread"]
    if args.sanitize:
        checks = "address,undefined" if args.sanitize == "address" else "thread"
        flags.extend([f"-fsanitize={checks}", "-fno-sanitize-recover=all"])
    env = dict(os.environ, CSXX_GC_STATS="0")
    with TemporaryDirectory(prefix="csxx-tasks-") as directory:
        for name in ("small_heap", "listener", "tasks"):
            binary = Path(directory) / name
            source = sources / f"{name}.c"
            subprocess.run([os.environ.get("CSXX_CLANG", "clang"), *flags, source, "-lm", "-o", binary],
                           check=True, timeout=60)
            for stress in ("0", "1"):
                env["CSXX_GC_STRESS"] = stress
                out = subprocess.check_output([binary], env=env, timeout=60)
                expected = b"finished\n" * 8 if name == "tasks" else b""
                if out != expected:
                    raise SystemExit(f"Unexpected {name} output: {out!r}")
        binary = Path(directory) / "tasks"
        for case, reason in [
            ("fatal", "negative sleep duration"),
            ("overlap", "invalid task arguments"),
            ("range", "invalid task arguments"),
            ("forged", "expected a cancellation token"),
            ("nested", "too many active tasks (limit 128)"),
        ]:
            failed = subprocess.run([binary, case], env=env, capture_output=True, timeout=15)
            expected = f"CSharpX runtime error: {reason}\n".encode()
            if failed.returncode != 1 or failed.stderr != expected:
                raise SystemExit(f"Unexpected worker failure: {failed!r}")
    print("Native heap, listener and task checks passed")


if __name__ == "__main__":
    main()
