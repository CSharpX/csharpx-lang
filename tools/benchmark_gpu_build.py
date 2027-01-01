"""Measure cold and warm GPU build latency in an isolated copy of GpuPitch."""
import argparse
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--backend", default="cpu", choices=("cpu", "nvidia", "ascend", "ascend-a2"))
    parser.add_argument("--repeat", type=int, default=3, help="Warm builds after an initial cold build")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args()
    if args.repeat < 1:
        parser.error("repeat must be positive")
    with tempfile.TemporaryDirectory(prefix="csxx-build-") as tmp:
        project = Path(tmp) / "GpuPitch"
        project.mkdir()
        source = Path(__file__).resolve().parents[1] / "examples" / project.name
        for file in ("Program.csxx", "Kernels.csxx"):
            shutil.copy(source / file, project)
        env = {**os.environ, "CSXX_CACHE_DIR": str(Path(tmp) / "cache"), "CSXX_BUILD_TRACE": "1"}
        env.pop("CSXX_NO_CACHE", None)
        results = []
        for i in range(args.repeat + 1):
            start = time.perf_counter_ns()
            result = subprocess.run(
                [args.compiler.resolve(), "gpu", "build", project, "--backend", args.backend, "--release"],
                env=env, capture_output=True, text=True,
            )
            elapsed = round((time.perf_counter_ns() - start) / 1e6, 2)
            if result.returncode:
                raise SystemExit(result.stderr)
            stages = [json.loads(line.removeprefix("csxx-trace ")) for line in result.stderr.splitlines()
                      if line.startswith("csxx-trace ")]
            results.append({"ms": elapsed, "events": stages})
            if not args.json:
                hits = [e["stage"] for e in stages if e["status"] == "hit"
                        and e["stage"] in ("frontend", "gpu-device", "object", "link", "runtime")]
                print(f"{i:2}  {elapsed:9.2f} ms   hits  {', '.join(hits) or '-'}")
        warm = statistics.median(r["ms"] for r in results[1:])
        if args.json:
            print(json.dumps({"backend": args.backend, "median_warm_ms": warm, "builds": results}, indent=2))
        else:
            print(f"Warm median  {warm:.2f} ms")


if __name__ == "__main__":
    main()
