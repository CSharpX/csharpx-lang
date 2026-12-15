"""Compare the same Adler-32 computation on a file stream and a full byte array."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
from tempfile import TemporaryDirectory, TemporaryFile
from time import perf_counter_ns
import zlib


ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "examples/FileHash/Program.csxx"
MIB = 1024 * 1024


def measure(app, data, expected, env):
    with TemporaryFile() as out, TemporaryFile() as err:
        actions = [(os.POSIX_SPAWN_DUP2, out.fileno(), 1),
                   (os.POSIX_SPAWN_DUP2, err.fileno(), 2)]
        start = perf_counter_ns()
        pid = os.posix_spawn(str(app), [str(app), str(data)], env, file_actions=actions)
        _, status, stats = os.wait4(pid, 0)
        elapsed = perf_counter_ns() - start
        out.seek(0)
        err.seek(0)
        actual, errors = out.read(), err.read()
        if status or actual != expected or errors:
            raise RuntimeError(f"Bad result from {app}: {status}, {actual!r}, {errors!r}")
        peak = stats.ru_maxrss * (1024 if platform.system() == "Linux" else 1)
        return {"elapsed_ns": elapsed, "peak_rss_bytes": peak or None}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/csxx")
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if platform.system() not in ("Darwin", "Linux"):
        parser.error("this benchmark requires macOS or Linux")
    if not 1 <= args.rounds <= 100:
        parser.error("rounds must be in 1..100")
    compiler = args.compiler.resolve()
    source = SOURCE.read_text(encoding="utf-8")
    if source.count("File.OpenRead(path)") != 1:
        raise SystemExit("Update the benchmark for the new FileHash source")
    versions = {
        "Stream": source,
        "Whole": source.replace("File.OpenRead(path)", "new MemoryStream(File.ReadAllBytes(path))"),
    }
    env = dict(os.environ, CSXX_GC_STRESS="0", CSXX_GC_STATS="0")
    samples = []
    result = {
        "platform": platform.platform(),
        "compiler": subprocess.check_output([compiler, "--version"], text=True).strip(),
        "clang": subprocess.check_output([env.get("CSXX_CLANG", "clang"), "--version"],
                                         text=True).splitlines()[0],
        "source_sha256": hashlib.sha256(SOURCE.read_bytes()).hexdigest(),
        "rounds": args.rounds, "warmups": 1, "samples": samples,
    }
    with TemporaryDirectory(prefix="csxx-streams-") as temp:
        directory = Path(temp)
        programs = {}
        for name, program in versions.items():
            src = directory / f"{name}.csxx"
            src.write_text(program, encoding="utf-8")
            subprocess.run([compiler, "build", src, "--release"], env=env, check=True, timeout=120)
            programs[name] = directory / "bin/Release" / name
        data = directory / "data.bin"
        block = bytes(range(256)) * 4096
        for size in (1, 64):
            checksum = 1
            with data.open("wb") as f:
                for _ in range(size):
                    f.write(block)
                    checksum = zlib.adler32(block, checksum)
            expected = f"{checksum}  {data}\n".encode()
            for i in range(args.rounds + 1):
                order = list(programs) if i % 2 == 0 else list(reversed(programs))
                for name in order:
                    sample = measure(programs[name], data, expected, env)
                    samples.append(dict(mode=name, mib=size, checksum=checksum, round=i, **sample))
            for name in programs:
                rows = [s for s in samples if s["mib"] == size and s["mode"] == name and s["round"]]
                ms = median(s["elapsed_ns"] for s in rows) / 1e6
                peak = [s["peak_rss_bytes"] for s in rows]
                rss = f"{median(peak)/MIB:.2f} MiB" if all(peak) else "unavailable"
                print(f"{name} {size} MiB, median {ms:.3f} ms, peak RSS {rss}")
    if args.output:
        args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
