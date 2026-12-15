"""Compare native file copy strategies using a common payload and SHA-256 oracle."""

import argparse
import hashlib
import itertools
import json
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
from tempfile import TemporaryDirectory

from streams import MIB, ROOT, measure


SOURCE = """using System;
using System.IO;

await using var source = File.OpenRead(args[0]);
await using var target = File.Open(args[0] + ".copy", FileMode.CreateNew);
%s
Console.WriteLine(target.Length);
"""
COPIES = {
    "Sync": "source.CopyTo(target, 65536);",
    "Async": "await source.CopyToAsync(target, 65536);",
    "Loop": """var bytes = new byte[65536];
int n = await source.ReadAsync(bytes, 0, bytes.Length);
while (n != 0)
{
    await target.WriteAsync(bytes, 0, n);
    n = await source.ReadAsync(bytes, 0, bytes.Length);
}""",
}


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(MIB), b""):
            value.update(block)
    return value.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release/csxx")
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--mib", type=int, default=64)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if platform.system() not in ("Darwin", "Linux"):
        parser.error("requires macOS or Linux for per-child RSS")
    if not 1 <= args.rounds <= 60 or not 1 <= args.mib <= 1024:
        parser.error("use 1..60 rounds and 1..1024 MiB")
    csxx = args.compiler.resolve()
    env = dict(os.environ, CSXX_WORKERS="1", CSXX_FILE_WORKERS="1",
               CSXX_GC_STATS="0", CSXX_GC_STRESS="0")
    samples = []
    with TemporaryDirectory(prefix="csxx-transfers-") as temp:
        directory = Path(temp)
        data = directory / "input.bin"
        copy = directory / "input.bin.copy"
        with data.open("wb") as out:
            block = bytes(range(256)) * 4096
            for _ in range(args.mib):
                out.write(block)
            out.write(b"\x00\xff\x80")
        expected = digest(data)
        size = data.stat().st_size
        result = {
            "compiler": subprocess.check_output([csxx, "--version"], text=True).strip(),
            "clang": subprocess.check_output([env.get("CSXX_CLANG", "clang"), "--version"],
                                             text=True).splitlines()[0],
            "platform": platform.platform(), "bytes": size, "sha256": expected,
            "workers": 1, "file_workers": 1, "rounds": args.rounds, "warmups": 1,
            "samples": samples,
        }
        for name, body in COPIES.items():
            src = directory / f"{name}.csxx"
            src.write_text(SOURCE % body, encoding="utf-8")
            subprocess.run([csxx, "build", src, "--release"], check=True, env=env, timeout=120)
        orders = list(itertools.permutations(COPIES))
        for turn in range(args.rounds + 1):
            for name in orders[(turn - 1) % len(orders)]:
                program = directory / "bin/Release" / name
                sample = measure(program, data, f"{size}\n".encode(), env)
                if digest(copy) != expected:
                    raise SystemExit(f"Wrong SHA-256 from {name} at round {turn}")
                copy.unlink()
                samples.append(dict(round=turn, mode=name, **sample))
    for name in COPIES:
        rows = [s for s in samples if s["mode"] == name and s["round"] > 0]
        ms = median(s["elapsed_ns"] for s in rows) / 1e6
        rss = [s["peak_rss_bytes"] for s in rows]
        peak = f"{median(rss) / MIB:.2f} MiB" if all(rss) else "unavailable"
        print(f"{name} median {ms:.3f} ms, peak RSS {peak}")
    if args.output:
        args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
