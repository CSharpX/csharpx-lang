"""Run five native implementations of the frozen v1 request log on a Unix host."""

import argparse
import json
import os
from pathlib import Path
import platform
import random
import re
import shutil
import subprocess
import tempfile
import time

import log_ab
import workload


def orders(names, groups, seed):
    """Rotate a new permutation per group and pair every order with its reverse."""
    rng = random.Random(seed)
    order = list(names)
    for _ in range(groups):
        rng.shuffle(order)
        for offset in range(len(order)):
            rotated = order[offset:] + order[:offset]
            yield rotated
            yield rotated[::-1]


def dependencies(program, env):
    if platform.system() == "Darwin":
        output = subprocess.check_output(["otool", "-L", program], env=env, text=True)
        return [line.split(" (compatibility")[0].strip() for line in output.splitlines()[1:]]
    output = subprocess.check_output(["readelf", "-d", program], env=env, text=True)
    return re.findall(r"\(NEEDED\).*?\[(.+?)\]", output)


def build(work, compiler, env, cpp_reader):
    durations = []
    programs, info = workload.build(work, compiler, env, durations_ns=durations)
    info["command_elapsed_ns"] = durations
    info["csxx_sha256"] = log_ab.digest(compiler)

    def run(*args):
        start = time.perf_counter_ns()
        subprocess.run(args, cwd=work, env=env, check=True)
        durations.append(time.perf_counter_ns() - start)
        info["commands"].append(list(args))

    def identify(*args, **kwargs):
        return subprocess.check_output(args, cwd=work, env=env, text=True, **kwargs).strip()

    versions = info["versions"]
    versions["clang++"] = identify("clang++", "--version").splitlines()[0]
    macros = identify("clang++", "-std=c++20", "-x", "c++", "-E", "-dM", "-",
                      input="#include <version>\n")
    versions["cxx_library"] = dict(re.findall(
        r"^#define (_LIBCPP_VERSION|__GLIBCXX__|_GLIBCXX_RELEASE) (\S+)", macros, re.M))
    versions["go"] = identify("go", "version")
    info["go_env"] = json.loads(identify("go", "env", "-json", "GOOS", "GOARCH", "GOAMD64",
                                         "GOARM64", "CGO_ENABLED", "GOFLAGS", "GOEXPERIMENT"))
    info["cpp_reader"] = cpp_reader
    flags = ["-DUSE_POSIX_GETLINE"] if cpp_reader == "posix" else []
    for name, source, args in (
        ("C++", "main.cpp", ["clang++", "-std=c++20", "-O2", *flags, "main.cpp", "-o", "C++"]),
        ("Go", "main.go", ["go", "build", "-o", "Go", "main.go"]),
    ):
        shutil.copyfile(workload.ROOT / "benchmarks/workload-five" / source, work / source)
        info["source_sha256"][source] = log_ab.digest(work / source)
        run(*args)
        programs[name] = work / name
        workload.finish_binary(programs[name], run)
    info["binary_bytes"] = {n: p.stat().st_size for n, p in programs.items()}
    info["binary_sha256"] = {n: log_ab.digest(p) for n, p in programs.items()}
    info["dynamic_dependencies"] = {n: dependencies(p, env) for n, p in programs.items()}
    info["formats"] = {n: identify("file", "-b", p) for n, p in programs.items()}
    machine = platform.machine()
    arch = {"arm64": ("arm64", "aarch64"), "aarch64": ("arm64", "aarch64"),
            "x86_64": ("x86_64", "x86-64")}.get(machine, (machine,))
    for name, description in info["formats"].items():
        if not any(label in description for label in arch):
            raise RuntimeError(f"Unexpected architecture for {name} on {machine}: {description}")
    return programs, info


def measure(result, programs, data, expected, env):
    n = len(programs)
    warmups = result["warmups"]
    for phase, count in [("warmup", warmups), ("measured", result["rounds"])]:
        groups = (count + 2 * n - 1) // (2 * n)
        sequence = orders(programs, groups, result["order_seed"] + (phase == "warmup"))
        for i in range(count):
            order = next(sequence)
            modes = ("workload", "empty") if i % 2 else ("empty", "workload")
            for mode in modes:
                for position, name in enumerate(order, 1):
                    item = dict(phase=phase, round=i + 1, position=position, mode=mode,
                                program=name, verified=False)
                    result["samples"].append(item)
                    item.update(workload.sample(programs[name], mode, data, expected, env, cpu=True))
                    item["verified"] = True
    summary = {}
    for name in programs:
        record = workload.summarize(result["samples"], name, result["input"])
        for key in ("user_cpu_s", "system_cpu_s"):
            record[key] = workload.stats([s[key] for s in result["samples"] if s["program"] == name
                                          and s["phase"] == "measured" and s["mode"] == "workload"])
        summary[name] = record
    result.update(summary=summary, status="verified")


def run(opts, work, result):
    env = workload.environment()
    for var in ("CSXX_SPLIT_VIEWS", "GOARCH", "GOOS", "GOAMD64", "GOARM64", "GOEXPERIMENT",
                "GOMAXPROCS", "GOMEMLIMIT", "GOGC", "GODEBUG"):
        env.pop(var, None)
    env.update(GOENV="off", GOFLAGS="", GOTOOLCHAIN="local", LC_ALL="C")
    data = work / "requests.tsv"
    info, expected = workload.generate(data, opts.rows)
    if (info["sha256"], info["sorted_output_sha256"]) != log_ab.FIXTURES[opts.rows]:
        raise ValueError("Frozen input or expected output changed")
    result["input"] = info
    result["logical_cpus"] = os.cpu_count()
    result["driver_sha256"] = {file: log_ab.digest(Path(__file__).with_name(file))
                               for file in ("workload.py", "log_ab.py", "log_five.py")}
    programs, result["build"] = build(work, log_ab.compiler_path(opts.csxx), env, opts.cpp_reader)
    result["GOMAXPROCS"] = int(subprocess.check_output([programs["Go"], "--maxprocs"], env=env))
    measure(result, programs, data, expected, env)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--csxx", default="csxx")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rows", type=int, choices=sorted(log_ab.FIXTURES), default=100000)
    parser.add_argument("--groups", type=int, default=3, help="each group contains ten measured rounds")
    parser.add_argument("--cpp-reader", choices=("iostream", "posix"), default="iostream")
    parser.add_argument("--seed", type=int, default=0xC51905)
    opts = parser.parse_args()
    if platform.system() not in ("Darwin", "Linux") or opts.groups < 1:
        parser.error("Choose macOS or Linux and at least one group")
    result = dict(schema_version=1, case="log-v1-five", host=log_ab.host(), python=platform.python_version(),
                  order_seed=opts.seed, warmups=3, rounds=10 * opts.groups, status="failed", samples=[],
                  timing="whole processes, warm file cache, fresh processes per mode")
    opts.output.parent.mkdir(exist_ok=True, parents=True)
    with opts.output.open("x", encoding="utf-8") as out:
        try:
            with tempfile.TemporaryDirectory(prefix="csxx-five-") as directory:
                run(opts, Path(directory), result)
        except Exception as error:
            result["error"] = str(error)
            raise
        finally:
            json.dump(result, out, indent=2)
            out.write("\n")
    workload.report(result["summary"], result["build"]["binary_bytes"])


if __name__ == "__main__":
    main()
