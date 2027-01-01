"""Count managed-root lowering costs for wide methods or a real CSharpX project."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


def probe(width):
    body = ["using System;", "int seed = args.Length;"]
    for i in range(width):
        body.append(f'string s{i} = "root{i}-" + seed; Probe.Tick();')
    for i in range(width):
        body.append(f'if (s{i} != "root{i}-" + seed) throw new Exception("root {i}");')
    body += ['Console.WriteLine("ok");', """static class Probe {
    public static void Tick() {
        for (int i = 0; i < 3; i++) {
            var a = new string[4];
            a[0] = "temporary" + i;
        }
    }
}"""]
    return "\n".join(body)


def measure(compiler, source, verify):
    with tempfile.TemporaryFile() as ir:
        start = time.perf_counter()
        subprocess.run([compiler, "emit-ir", source, "--no-cache"], check=True, stdout=ir, timeout=300)
        elapsed = time.perf_counter() - start
        size = ir.tell()
        ir.seek(0)
        # Count in chunks to avoid materializing several copies of a large module.
        needle = b"getelementptr ptr, ptr %gc.frame,"
        lines = 0
        addresses = 0
        carry = b""
        while data := ir.read(1024 * 1024):
            lines += data.count(b"\n")
            chunk = carry + data
            addresses += chunk.count(needle)
            carry = chunk[-(len(needle) - 1):]
    result = dict(compiler=str(compiler), ir_bytes=size, ir_lines=lines, frame_geps=addresses,
                  emit_ms=round(1000 * elapsed, 2))
    if verify:
        env = dict(os.environ, CSXX_GC_STRESS="1")
        for mode in ([], ["--release"]):
            run = subprocess.run([compiler, "run", source, "--no-cache", *mode],
                                 check=True, capture_output=True, text=True, timeout=300, env=env)
            if run.stdout.strip() != "ok":
                raise RuntimeError(f"wrong output in {mode}: {run.stdout!r}")
        result["stress_debug_release"] = True
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--project", type=Path, help="Measure IR only for this exact program")
    parser.add_argument("--width", type=int, action="append", help="Number of locals and calls")
    parser.add_argument("--verify", action="store_true", help="Run generated probes under GC stress")
    args = parser.parse_args()
    if args.project and (args.verify or args.width):
        parser.error("--project only measures an existing program")
    compilers = [args.compiler] if not args.baseline else [args.baseline, args.compiler]
    with tempfile.TemporaryDirectory(prefix="csxx-gc-frame-") as temp:
        for width in ([None] if args.project else args.width or [16, 64, 256]):
            source = args.project
            if width is not None:
                if width <= 0:
                    parser.error("width must be positive")
                source = Path(temp) / f"Wide{width}.csxx"
                source.write_text(probe(width), encoding="utf-8")
            for compiler in compilers:
                result = measure(compiler.resolve(), source.resolve(), args.verify)
                print(json.dumps({"source": source.name, "width": width, **result}), flush=True)


if __name__ == "__main__":
    main()
