"""Measure CSharpX specialization rounds using a disposable CSharpX decoder."""

import argparse
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]


def check(compiler, project, cache, backend):
    cmd = [compiler, "check", project] if backend == "native" else [
        compiler, "gpu", "check", project, "--backend", backend,
    ]
    env = dict(os.environ, CSXX_BUILD_TRACE="1", CSXX_CACHE_DIR=str(cache))
    env.pop("CSXX_NO_CACHE", None)
    start = time.perf_counter_ns()
    run = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=300)
    elapsed = time.perf_counter_ns() - start
    if run.returncode:
        raise SystemExit(run.stderr[-4000:])
    trace = [json.loads(line.removeprefix("csxx-trace ")) for line in run.stderr.splitlines()
             if line.startswith("csxx-trace ")]
    checks = [event["us"] for event in trace if event["stage"] == "check"]
    probes = [event for event in trace if event["stage"] == "specialization"]
    bodies = [event for event in trace if event["stage"] == "bodies"]
    return {
        "wall_ms": elapsed / 1e6,
        "check_ms": sum(checks) / 1000,
        "rounds": len(checks),
        "probes": len(probes),
        "probe_bodies_checked": sum(event["checked"] for event in probes),
        "probe_bodies_deferred": sum(event["total"] - event["checked"] for event in probes),
        "requests": sum(event["requests"] for event in probes),
        "reused": sum(event["reused"] for event in bodies),
        "bodies": sum(event["total"] for event in bodies),
    }


def trial(compiler, base, backend):
    project = base / "examples/TorchTransformer"
    for sub in ("examples/TorchTransformer", "libraries/TorchSharp"):
        shutil.copytree(ROOT / sub, base / sub, ignore=shutil.ignore_patterns("bin", "obj", "target"))
    source = project / "Program.csxx"
    cache = base / "cache"
    cold = check(compiler, project, cache, backend)
    if cold["rounds"] < 1:
        raise SystemExit("No check events. Verify CSXX_BUILD_TRACE support.")
    warm = check(compiler, project, cache, backend)
    before = source.read_text(encoding="utf-8")
    after = before.replace("bool trace = false;", "bool trace = true;", 1)
    if after == before:
        raise SystemExit("Missing trace initializer in the decoder example")
    source.write_text(after, encoding="utf-8")
    edited = check(compiler, project, cache, backend)
    return {"cold": cold, "warm": warm, "edit": edited}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("compiler", type=Path)
    p.add_argument("--baseline", type=Path, help="Alternate run order against this compiler")
    p.add_argument("--backend", choices=("native", "cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"),
                   default="native")
    p.add_argument("--repeat", type=int, default=3)
    p.add_argument("--json", action="store_true")
    args = p.parse_args()
    if args.repeat < 1:
        p.error("--repeat must be positive")
    versions = {"candidate": args.compiler.resolve()}
    if args.baseline:
        versions["baseline"] = args.baseline.resolve()
    rows = {name: [] for name in versions}
    for i in range(args.repeat):
        for label in list(versions)[::1 if i % 2 == 0 else -1]:
            with tempfile.TemporaryDirectory(prefix="csxx-frontend-") as tmp:
                rows[label].append(trial(versions[label], Path(tmp), args.backend))
    medians = {}
    for label, results in rows.items():
        medians[label] = {}
        for stage, metrics in results[0].items():
            medians[label][stage] = {
                key: round(statistics.median(r[stage][key] for r in results), 3) for key in metrics
            }
    if args.json:
        print(json.dumps(dict(backend=args.backend, medians=medians, runs=rows), indent=2))
    else:
        for label, result in medians.items():
            for stage, m in result.items():
                print(f"{label:10} {stage:4} {m['wall_ms']:9.2f} ms wall, {m['check_ms']:9.2f} ms check, "
                      f"{m['rounds']} rounds, {m['probe_bodies_checked']} checked in probes, "
                      f"{m['probe_bodies_deferred']} deferred, {m['reused']}/{m['bodies']} reused")


if __name__ == "__main__":
    main()
