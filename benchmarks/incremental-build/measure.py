"""Compare incremental CSharpX builds with clean builds after every edit."""

import argparse
from contextlib import contextmanager, nullcontext
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
import sys
import tempfile
from time import perf_counter_ns

import fixtures

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import log_ab

COMMANDS = {"check": [], "build": ["--release"], "symbols": []}
TRACE = b"csxx-trace "


def fingerprint(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def apply(root, files):
    for name, source in files.items():
        path = root / name
        data = source.encode()
        if path.exists():
            if path.read_bytes() == data:
                continue
            # Preserve mtime even for same-size edits. Metadata alone cannot prove a hit.
            stat = path.stat()
            path.write_bytes(data)
            os.utime(path, ns=(stat.st_atime_ns, stat.st_mtime_ns))
        else:
            path.parent.mkdir(exist_ok=True)
            path.write_bytes(data)


@contextmanager
def clean_outputs(app):
    # Keep the exact same source and output paths for diagnostics and IR comparisons.
    with tempfile.TemporaryDirectory(dir=app.parent) as tmp:
        for name in ("bin", "obj"):
            if (app / name).exists():
                (app / name).rename(Path(tmp) / name)
        try:
            yield
        finally:
            for name in ("bin", "obj"):
                if (app / name).exists():
                    shutil.rmtree(app / name)
                if (Path(tmp) / name).exists():
                    (Path(tmp) / name).rename(app / name)


def split_trace(stderr):
    diagnostics = []
    stages = {}
    for line in stderr.splitlines(keepends=True):
        if not line.startswith(TRACE):
            diagnostics.append(line)
            continue
        event = json.loads(line[len(TRACE):])
        stage = stages.setdefault(event["stage"], {})
        counter = stage.setdefault(event["status"], {"calls": 0, "us": 0})
        counter["calls"] += 1
        counter["us"] += event["us"]
        if event["stage"] == "bodies" and "reused" in event:
            for key in ("reused", "total"):
                counter[key] = counter.get(key, 0) + event[key]
    return b"".join(diagnostics), stages


def invoke(compiler, command, app, env, expected):
    start = perf_counter_ns()
    proc = subprocess.run([compiler, command, *COMMANDS[command]], env=env, cwd=app,
                          capture_output=True, timeout=120)
    elapsed = perf_counter_ns() - start
    stderr, stages = split_trace(proc.stderr)
    if command != "symbols" and isinstance(expected, str):
        if proc.returncode != 1 or expected.encode() not in stderr or b"Program.csxx:" not in stderr:
            raise ValueError(f"{command} should report {expected} at its caller: {proc!r}")
    elif proc.returncode != 0:
        raise ValueError(f"{command} failed: {stderr!r}")
    return elapsed, stages, (proc.returncode, proc.stdout, stderr)


def native_symbols(binary):
    # POSIX nm prints name, type, value and size. Layout and ASLR do not
    # determine the identity of an exported or imported symbol.
    output = subprocess.check_output(["nm", "-gP", binary], timeout=30)
    symbols = sorted(line.split()[:2] for line in output.splitlines() if line.strip())
    if not any(name in (b"main", b"_main") for name, _ in symbols):
        raise ValueError("Missing native main symbol")
    return b"\n".join(b" ".join(row) for row in symbols)


def observe(compiler, root, env, clean, trace, expected):
    app = root / "App"
    elapsed, stages, evidence = {}, {}, {}
    env = dict(env)
    if clean:
        env["CSXX_NO_CACHE"] = "1"
    if trace:
        env["CSXX_BUILD_TRACE"] = "1"
    for command in COMMANDS:
        # 'check' should never prime the frontend we time in 'build'.
        cache = root / ("disabled" if clean else "cache") / command
        flags = dict(env, CSXX_CACHE_DIR=str(cache))
        elapsed[command], stages[command], evidence[command] = invoke(compiler, command, app, flags, expected)
    sample = dict(elapsed_ns=elapsed)
    if trace:
        sample["stages"] = stages
    if isinstance(expected, int):
        output = app / "obj/Release"
        evidence["ir"] = (output / "Build.ll").read_bytes()
        if (app / "value.c").exists():
            evidence["header"] = (output / "Build.h").read_bytes()
        binary = app / "bin/Release" / ("Build.exe" if os.name == "nt" else "Build")
        run = subprocess.run([binary], cwd=app, env=env, capture_output=True, timeout=30)
        evidence["run"] = run.returncode, run.stdout, run.stderr
        if (run.returncode != expected % 97 or run.stdout.replace(b"\r\n", b"\n") != f"{expected}\n".encode()
                or run.stderr):
            raise ValueError(f"Expected {expected} and exit {expected % 97}, got {run!r}")
        if platform.system() in ("Darwin", "Linux"):
            evidence["native_symbols"] = native_symbols(binary)
        sample.update(binary_bytes=binary.stat().st_size, binary_sha256=log_ab.digest(binary))
    return sample, evidence


def check_trace(label, samples, count, standalone):
    for command, stages in samples["clean"]["stages"].items():
        if any("hit" in counts for counts in stages.values()):
            raise ValueError(f"CSXX_NO_CACHE=1 reported a hit during {command}: {stages}")
    for command in ("check", "build"):
        stages = samples["cached"]["stages"][command]
        if label == "unchanged":
            required = ["frontend"]
            if standalone and command == "build" and platform.system() in ("Linux", "Darwin"):
                required += ["object", "runtime"]
            for stage in required:
                if "hit" not in stages.get(stage, {}):
                    raise ValueError(f"Missing {stage} hit for unchanged {command}: {stages}")
        elif label in ("private", "signature", "generic", "constant", "reference", "library"):
            hits = stages.get("parse", {}).get("hit", {}).get("calls", 0)
            if hits != count - 1:
                raise ValueError(f"Expected {count - 1} unchanged files for {command}: {stages}")
            if label == "private":
                bodies = stages.get("bodies", {}).get("partial", {})
                if not 0 < bodies.get("reused", 0) < bodies.get("total", 0):
                    raise ValueError(f"Expected partial method reuse for {command}: {stages}")


def compare(clean, cached, root):
    for key in clean.keys() | cached.keys():
        if clean.get(key) != cached.get(key):
            raise ValueError(f"Clean and incremental {key} differ: {str(clean.get(key))[:300]} "
                             f"vs {str(cached.get(key))[:300]}")
    # Compare the original symbol stream before removing the temporary path for the report.
    symbols = json.loads(clean["symbols"][1])
    if not symbols:
        raise ValueError("Missing source declarations")
    for symbol in symbols:
        symbol["file"] = Path(symbol["file"]).relative_to(root).as_posix()
    result = dict(symbols_sha256=fingerprint(symbols), symbols=len(symbols))
    if "run" in clean:
        result.update(exit_code=clean["run"][0], stdout_sha256=hashlib.sha256(clean["run"][1]).hexdigest())
        for key in ("ir", "header", "native_symbols"):
            if key in clean:
                result[key + "_sha256"] = hashlib.sha256(clean[key]).hexdigest()
    return result


def trial(root, compiler, env, label, expected, iteration):
    # Round zero is reserved for traces. Reverse each following pair of measured rounds.
    order = ["cached", "clean"] if iteration % 2 else ["clean", "cached"]
    samples, evidence = {}, {}
    for variant in order:
        clean = variant == "clean"
        with clean_outputs(root / "App") if clean else nullcontext():
            samples[variant], evidence[variant] = observe(compiler, root, env, clean, not iteration, expected)
    if not iteration:
        standalone = not (root / "App/value.c").exists()
        count = len(list((root / "App").glob("*.csxx"))) if standalone else 2
        check_trace(label, samples, count, standalone)
    verified = compare(evidence["clean"], evidence["cached"], root)
    cache_bytes = {name: sum(p.stat().st_size for p in (root / "cache" / name).rglob("*") if p.is_file())
                   for name in COMMANDS}
    return dict(round=iteration, order=order, cache_bytes=cache_bytes, **samples), verified


def summarize(rounds):
    medians, reductions = {}, {}
    for command in COMMANDS:
        times = {mode: [row[mode]["elapsed_ns"][command] for row in rounds] for mode in ("clean", "cached")}
        medians[command] = {k: median(values) / 1e6 for k, values in times.items()}
        if len(rounds) >= 6:
            reductions[command] = log_ab.paired(times["clean"], times["cached"])
    return dict(median_ms=medians, paired_elapsed_reduction=reductions)


def measure(name, edits, compiler, env, rounds):
    revisions = list(edits)
    cases = {}
    # Exercise paths with spaces separately from linker dependency-file parsing.
    prefix = "CSharpX BUILD " if name == "dependencies" else "CSXX-BUILD-"
    for i in range(rounds + 1):
        with tempfile.TemporaryDirectory(prefix=prefix) as tmp:
            root = Path(tmp).resolve()
            for label, files, expected in revisions:
                apply(root, files)
                try:
                    row, verified = trial(root, compiler, env, label, expected, i)
                except Exception as error:
                    raise RuntimeError(f"{name}/{label}, round {i}: {error}") from error
                if i == 0:
                    cases[label] = dict(input_sha256=fingerprint(files), expected=expected,
                                        verified=verified, trace=row, samples=[])
                else:
                    cases[label]["samples"].append(row)
            if any(p.is_file() for p in (root / "disabled").rglob("*")):
                raise ValueError("CSXX_NO_CACHE=1 wrote cache entries")
    for label, case in cases.items():
        print(f"{name:>12} {label:<12} verified", end="")
        if rounds:
            case.update(summarize(case["samples"]))
            times = case["median_ms"]["build"]
            print(f"   clean {times['clean']:8.2f} ms   cached {times['cached']:8.2f} ms", end="")
        print(flush=True)
    return cases


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", default="csxx")
    parser.add_argument("--smoke", action="store_true", help="trace and verify eight files plus dependencies")
    parser.add_argument("--rounds", type=int, default=6, help="measured pairs per revision after trace validation")
    parser.add_argument("--output", type=Path, required=True)
    opts = parser.parse_args(argv)
    if opts.output.exists() or opts.output.is_symlink():
        parser.error("choose a new output file")
    if not 1 <= opts.rounds <= 100:
        parser.error("use 1..100 rounds")
    if opts.smoke:
        opts.rounds = 0
    return opts


def main():
    opts = arguments()
    compiler = log_ab.compiler_path(opts.compiler)
    env = {k: v for k, v in os.environ.items() if not k.startswith("CSXX_") or k == "CSXX_CLANG"}
    doctor = json.loads(subprocess.check_output([compiler, "doctor", "--json"], env=env, timeout=120))
    report = dict(case="build-v1", schema_version=1, smoke=opts.smoke, rounds=opts.rounds,
                  host=log_ab.host(), python=platform.python_version(), compiler=doctor["csxx"]["version"],
                  compiler_sha256=log_ab.digest(compiler), clang=doctor["clang"]["version"],
                  target=doctor["clang"]["target"], commands=COMMANDS,
                  runner_sha256={p.name: log_ab.digest(p) for p in (Path(__file__), HERE / "fixtures.py",
                                                                    HERE.parent / "log_ab.py")})
    suites = {str(n): fixtures.project(n) for n in ([8] if opts.smoke else [1, 50, 500])}
    suites["dependencies"] = fixtures.dependencies()
    report["suites"] = {name: measure(name, edits, compiler, env, opts.rounds) for name, edits in suites.items()}
    opts.output.parent.mkdir(parents=True, exist_ok=True)
    with opts.output.open("x", encoding="utf-8") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")


if __name__ == "__main__":
    main()
