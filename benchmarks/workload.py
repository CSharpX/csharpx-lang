"""Build and measure three standalone native request-log aggregators on macOS or Linux."""

import argparse
import hashlib
import itertools
import json
import os
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "benchmarks" / "workload"
SEED = 0xC5_08_2026
ROUTES = [
    f"/api/{service}/{shard:02}"
    for service in ("cart", "search", "account", "item", "orders", "feed", "price", "stock")
    for shard in range(16)
]
STATUSES = [200] * 8 + [201, 204, 304, 400, 404, 429, 500, 503]


def generate(path, rows):
    """Write deterministic LF-terminated ASCII records and compute an independent oracle."""
    state = SEED
    totals = {}
    digest = hashlib.sha256()
    with path.open("wb") as stream:
        for _ in range(rows):
            state = (state * 6364136223846793005 + 1442695040888963407) % (1 << 64)
            route = ROUTES[state >> 57]
            status = STATUSES[(state >> 53) & 15]
            size = (state >> 26) % 8_000_000 + 64
            micros = state % 2_000_000 + 1
            line = f"{route}\t{status}\t{size}\t{micros}\n".encode("ascii")
            stream.write(line)
            digest.update(line)

            row = totals.setdefault(route, [0] * 6)
            row[0] += 1
            row[1] += 400 <= status < 500
            row[2] += status >= 500
            row[3] += size
            row[4] += micros
            row[5] = max(row[5], micros)
    expected = sorted(
        ("\t".join([route, *map(str, row)]) + "\n").encode("ascii")
        for route, row in totals.items()
    )
    info = {
        "rows": rows, "groups": len(totals), "bytes": path.stat().st_size,
        "seed": SEED, "sha256": digest.hexdigest(),
        "sorted_output_sha256": hashlib.sha256(b"".join(expected)).hexdigest(),
    }
    return info, expected


def environment():
    env = os.environ.copy()
    for key in ("CSXX_GC_STATS", "CSXX_GC_STRESS", "CSXX_GC_PROFILE"):
        env.pop(key, None)
    env.update(DOTNET_NOLOGO="1", DOTNET_CLI_TELEMETRY_OPTOUT="1",
               DOTNET_CLI_WORKLOAD_UPDATE_NOTIFY_DISABLE="1", DOTNET_CLI_UI_LANGUAGE="en-US")
    return env


def verify_aot(work, rid):
    obj = work / "src" / "obj"
    native = obj / "Release" / "net10.0" / rid / "native"
    for artifact in ("Analytics.o", "Analytics.ilc.rsp"):
        path = native / artifact
        if not path.is_file() or not path.stat().st_size:
            raise RuntimeError(f"Missing Native AOT artifact {artifact}. Refusing a JIT host.")
    # A fresh SDK publish must contain only a standalone program and debug information.
    for entry in (work / "publish").iterdir():
        if entry.name not in ("Analytics", "Analytics.dSYM", "Analytics.dbg"):
            raise RuntimeError(f"Unexpected Native AOT dependency {entry.name}")
    packs = json.loads((obj / "project.assets.json").read_bytes())["libraries"]
    for pack in packs:
        if pack.lower().startswith(f"runtime.{rid}.microsoft.dotnet.ilcompiler/10."):
            return pack.split("/")[1]
    raise RuntimeError("The .NET 10 Native AOT compiler for this host was not restored.")


def finish_binary(program, run):
    name = program.name
    if platform.system() == "Darwin":
        run("strip", "-S", "-x", name)
        run("codesign", "--force", "--sign", "-", "--timestamp=none", name)
    else:
        run("strip", "--strip-all", name)
    if not program.is_file():
        raise RuntimeError(f"Missing executable for {name}")


def build(work, csxx, env, *, durations_ns=None):
    commands = []

    def run(*args):
        command = [str(arg).replace(str(ROOT), "$REPO") for arg in args]
        if os.path.isabs(command[0]):
            command[0] = "$CSXX"
        commands.append(command)
        start = time.perf_counter_ns()
        subprocess.run(args, cwd=work, env=env, check=True)
        if durations_ns is not None:
            durations_ns.append(time.perf_counter_ns() - start)

    def version(*args):
        return subprocess.check_output(args, cwd=work, env=env, text=True).strip()

    if not csxx:
        run("cargo", "build", "--release", "--locked", "--manifest-path", ROOT / "Cargo.toml")
        csxx = ROOT / "target" / "release" / "csxx"
    csxx = csxx.resolve(strict=True)
    shutil.copytree(SOURCE, work / "src", ignore=shutil.ignore_patterns("bin", "obj"))
    # Select .NET 10 even if a newer SDK is installed alongside it.
    (work / "global.json").write_text(json.dumps({
        "sdk": {"version": "10.0.100", "rollForward": "latestFeature"}
    }))
    versions = {
        "CSharpX": version(csxx, "--version"),
        "clang": version(env.get("CSXX_CLANG", "clang"), "--version").splitlines()[0],
        "rustc": version("rustc", "-Vv"),
        "dotnet": version("dotnet", "--version"),
    }
    if not versions["dotnet"].startswith("10."):
        raise RuntimeError("Select the .NET 10 SDK for this comparison.")
    rid = version("dotnet", "--info")
    rid = next(line.split()[1] for line in rid.splitlines() if line.strip().startswith("RID:"))
    arch = {"arm64": "arm64", "aarch64": "arm64", "x86_64": "x64"}.get(platform.machine())
    if arch and not rid.endswith("-" + arch):
        raise RuntimeError(f"SDK {rid} does not match the Python host architecture.")
    run(csxx, "build", "src/Program.csxx", "--release")
    run("rustc", "--edition=2024", "-C", "opt-level=2", "src/main.rs", "-o", "rust-app")
    run("dotnet", "publish", "src/Analytics.csproj", "-c", "Release", "-r", rid,
        "--self-contained", "true", "-p:PublishAot=true", "-o", "publish")
    versions["ilcompiler"] = verify_aot(work, rid)

    programs = {}
    for name, source in {
        "CSharpX": work / "src/bin/Release/Program",
        "Rust": work / "rust-app",
        "NativeAOT": work / "publish" / "Analytics",
    }.items():
        program = work / name
        shutil.copy2(source, program)
        finish_binary(program, run)
        programs[name] = program
    return programs, {
        "versions": versions, "rid": rid, "commands": commands,
        "source_sha256": {
            name: hashlib.sha256((work / "src" / name).read_bytes()).hexdigest()
            for name in ("Program.csxx", "main.rs", "Analytics.csproj")
        },
        "binary_bytes": {name: path.stat().st_size for name, path in programs.items()},
    }


def sample(program, mode, data, expected, env, args=(), *, cpu=False):
    argv = [str(program)]
    if mode == "empty":
        argv.append("--empty")
        expected = []
    else:
        argv.extend(args)
    with data.open("rb") as inp, tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        actions = [
            (os.POSIX_SPAWN_DUP2, stream.fileno(), fd)
            for fd, stream in enumerate((inp, out, err))
        ]
        start = time.perf_counter_ns()
        pid = os.posix_spawn(argv[0], argv, env, file_actions=actions)
        _, status, usage = os.wait4(pid, 0)
        elapsed = time.perf_counter_ns() - start
        out.seek(0)
        err.seek(0)
        errors = err.read()
        if status or errors:
            code = os.waitstatus_to_exitcode(status)
            raise RuntimeError(f"{program.name} {mode} exited {code}, stderr={errors[:500]!r}")
        actual = sorted(out.readlines())
        if actual != expected:
            for got, want in itertools.zip_longest(actual, expected):
                if got != want:
                    raise ValueError(f"{program.name} {mode} produced {got!r}, expected {want!r}")
    # wait4 reports peak RSS per PID, in bytes on macOS and KiB on Linux.
    rss = usage.ru_maxrss * (1024 if platform.system() == "Linux" else 1)
    result = {"elapsed_ns": elapsed, "peak_rss_bytes": rss or None}
    if cpu:
        result.update(user_cpu_s=usage.ru_utime, system_cpu_s=usage.ru_stime)
    return result


def measure(programs, data, expected, env, warmups, rounds):
    orders = list(itertools.permutations(programs))
    results = []
    for phase, count in [("warmup", warmups), ("measured", rounds)]:
        for i in range(count):
            modes = ("empty", "workload") if i % 2 == 0 else ("workload", "empty")
            for mode in modes:
                for name in orders[i % len(orders)]:
                    observation = sample(programs[name], mode, data, expected, env)
                    results.append({
                        "phase": phase, "round": i + 1, "program": name, "mode": mode,
                        **observation,
                    })
    return results


def stats(values):
    if any(v is None for v in values):
        return None
    return {"median": median(values), "min": min(values), "max": max(values)}


def summarize(samples, name, info):
    selected = [s for s in samples if s["program"] == name and s["phase"] == "measured"]
    workloads = [s for s in selected if s["mode"] == "workload"]
    seconds = [s["elapsed_ns"] / 1e9 for s in workloads]
    return {
        "empty_ms": stats([s["elapsed_ns"] / 1e6 for s in selected if s["mode"] == "empty"]),
        "workload_ms": stats([s * 1000 for s in seconds]),
        "rows_per_second": stats([info["rows"] / s for s in seconds]),
        "mib_per_second": stats([info["bytes"] / (2**20 * s) for s in seconds]),
        "peak_rss_bytes": stats([s["peak_rss_bytes"] for s in workloads]),
    }


def report(summary, sizes):
    print("Median [min, max] across verified whole-process runs")
    for name, record in summary.items():
        print(f"{name} ({sizes[name]:,} executable bytes)")
        for metric, values in record.items():
            label = metric.replace("_", " ")
            if not values:
                print(f"  {label}: unavailable")
                continue
            print(f"  {label}: {values['median']:,.3f} "
                  f"[{values['min']:,.3f}, {values['max']:,.3f}]")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rows", type=int, default=100_000)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--warmups", type=int, default=3)
    parser.add_argument("--output", type=Path, help="Write metadata and every sample as JSON")
    parser.add_argument("--csxx", type=Path, help="Use this compiler instead of building release")
    args = parser.parse_args()
    if min(args.rows, args.rounds, args.warmups) < 1:
        parser.error("rows, rounds and warmups must be positive")
    if platform.system() not in ("Darwin", "Linux"):
        parser.error("this benchmark requires macOS or Linux")
    env = environment()
    with tempfile.TemporaryDirectory(prefix="csxx-workload-") as directory:
        work = Path(directory)
        programs, build_info = build(work, args.csxx, env)
        data = work / "requests.tsv"
        info, expected = generate(data, args.rows)
        print(f"{platform.platform()}, Python {platform.python_version()}")
        for tool, description in build_info["versions"].items():
            print(f"{tool}: {description.splitlines()[0]}")
        print(f"{args.rows:,} rows, {info['bytes']:,} bytes, SHA-256 {info['sha256']}")
        print(f"{args.warmups} warmups, {args.rounds} measured runs per mode and binary",
              flush=True)
        samples = measure(programs, data, expected, env, args.warmups, args.rounds)
        summary = {name: summarize(samples, name, info) for name in programs}
        report(summary, build_info["binary_bytes"])
        if args.output:
            result = {
                "platform": platform.platform(), "python": platform.python_version(),
                "build": build_info, "input": info,
                "warmups": args.warmups, "rounds": args.rounds,
                "summary": summary, "samples": samples,
            }
            args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
