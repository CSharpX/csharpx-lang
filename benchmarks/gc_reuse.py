"""Compare exact-size object reuse in the main heap and a single task on macOS or Linux."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
from statistics import median
import subprocess
from tempfile import TemporaryDirectory

import workload


def sources():
    source = (workload.SOURCE / "Program.csxx").read_text(encoding="utf-8")
    # Keep the same parser, dictionary, output and oracle in both programs.
    # The worker has no command-line startup benchmark, only the workload.
    start = source.index("var routes = ")
    end = source.index("sealed class Totals")
    worker = source[:source.index("if (args.Length")] + """using System.Threading.Tasks;
return await Task.Run(Worker.Aggregate);
static class Worker {
    public static int Aggregate() {
""" + source[start:end] + "}\n}\n" + source[end:]
    return {"Main": source, "Worker": worker}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=workload.ROOT / "target/release/csxx")
    parser.add_argument("--rows", type=int, default=100000)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if platform.system() not in ("Linux", "Darwin"):
        parser.error("workload.sample requires wait4 on Linux or macOS")
    if args.rows < 1 or args.rounds < 2 or args.rounds % 2:
        parser.error("choose positive rows and an even number of rounds >= 2")
    compiler = args.compiler.resolve(strict=True)
    base = dict(workload.environment(), CSXX_WORKERS="1", CSXX_GC_TRIM_ON_WAIT="0")
    base.pop("CSXX_GC_PROFILE_MODE", None)
    base.pop("CSXX_GC_PROCESS_REUSE_BYTES", None)
    base.update(CSXX_GC_REUSE_BYTES="0", CSXX_GC_TASK_REUSE_BYTES="0")
    version = subprocess.check_output([compiler, "--version"], text=True).strip()
    clang = subprocess.check_output([base.get("CSXX_CLANG", "clang"), "--version"],
                                    text=True).splitlines()[0]
    with TemporaryDirectory(prefix="csxx-reuse-") as tmp:
        root = Path(tmp)
        data = root / "input.tsv"
        info, expected = workload.generate(data, args.rows)
        report = dict(host=platform.platform(), compiler=version, clang=clang, input=info,
                      profile="Release", workers=1, warmups=1, rounds=args.rounds, variants={})
        for name, source in sources().items():
            file = root / f"{name}.csxx"
            file.write_text(source, encoding="utf-8")
            subprocess.run([compiler, "build", file, "--release"], cwd=root, env=base,
                           check=True, timeout=120)
            binary = root / "bin/Release" / name
            enabled = (dict(base, CSXX_GC_REUSE_BYTES="1048576") if name == "Main"
                       else dict(base, CSXX_GC_TASK_REUSE_BYTES="65536"))
            envs = {"off": base, "on": enabled}
            times = {key: [] for key in envs}
            for turn in range(args.rounds + 1):
                for key in reversed(envs) if turn % 2 else envs:
                    sample = workload.sample(binary, "workload", data, expected, envs[key])
                    if turn:
                        times[key].append(sample)

            # Inspect logical allocations separately so profile I/O stays out of the rankings.
            variants = report["variants"][name] = {}
            for key, env in envs.items():
                path = root / f"{name}-{key}.json"
                workload.sample(binary, "workload", data, expected,
                                dict(env, CSXX_GC_PROFILE=str(path), CSXX_GC_PROFILE_MODE="summary"))
                profile = json.loads(path.read_bytes())
                if (profile["schema"] != 2 or profile["events"]
                        or profile["heap_count"] != (1 if name == "Main" else 2)
                        or profile.get("process_reuse_limit_bytes") is not None
                        or profile["reuse_limit_bytes"] != int(env["CSXX_GC_REUSE_BYTES"])
                        or profile["task_reuse_limit_bytes"] != int(env["CSXX_GC_TASK_REUSE_BYTES"])):
                    raise RuntimeError(f"Unexpected GC configuration for {name} {key}")
                samples = times[key]
                elapsed = median(s["elapsed_ns"] for s in samples)
                rss = [s["peak_rss_bytes"] for s in samples if s["peak_rss_bytes"]]
                variants[key] = dict(source_sha256=hashlib.sha256(file.read_bytes()).hexdigest(),
                                     samples=samples, median_ns=elapsed,
                                     median_peak_rss_bytes=median(rss) if rss else None, gc=profile)
                print(f"{name} {key}: {elapsed / 1e6:.3f} ms, "
                      f"{profile['totals']['reused_bytes']:,} reused bytes")
            enabled_counts = variants["on"]["gc"]["totals"]
            disabled_counts = variants["off"]["gc"]["totals"]
            if disabled_counts["reused_bytes"] or enabled_counts["allocated_bytes"] != disabled_counts["allocated_bytes"]:
                raise RuntimeError(f"Logical allocations changed for {name}")
    if args.output:
        args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
