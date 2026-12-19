"""Compare the same checked request log with native CSharpX and Rust programs."""
import argparse
import json
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
import tempfile

import log_ab
import workload

ROOT = Path(__file__).resolve().parent


def build(directory, opts):
    env = workload.environment()
    for key in ("CSXX_SPLIT_VIEWS", "CSXX_ARRAY_BOUNDS"):
        env.pop(key, None)
    binaries, records, arguments = {}, {}, {}

    def command(*args, settings=env):
        subprocess.run(args, cwd=directory, env=settings, check=True, timeout=180,
                       stdout=subprocess.DEVNULL)

    def add(name, source, compiler, bounds=True):
        source = ROOT / source
        exe = directory / name
        rust = source.suffix == ".rs"
        ir = None
        if rust:
            flags = ["--edition=2024", "-C", "opt-level=2"]
            command("rustc", *flags, source, "-o", exe)
        else:
            flags = ["--no-cache", "build", "Program.csxx", "--release"]
            tmp = directory / (name + "-source")
            tmp.mkdir()
            shutil.copyfile(source, tmp / "Program.csxx")
            subprocess.run([compiler, *flags], cwd=tmp, check=True, timeout=180,
                           env=dict(env, CSXX_ARRAY_BOUNDS=str(int(bounds))),
                           stdout=subprocess.DEVNULL)
            ir = tmp / "obj/Release/Program.ll"
            code = ir.read_text(encoding="utf-8")
            if name.startswith("block") and ("call ptr @csxx_index_data(" in code) != bounds:
                raise ValueError("array snapshot switch was not applied")
            if name == "span" and "call i32 @csxx_try_utf8(" not in code:
                raise ValueError("missing UTF-8 parser")
            if name.endswith("text") and "call ptr @csxx_split_view(" not in code:
                raise ValueError("missing split optimization")
            shutil.copyfile(tmp / "bin/Release/Program", exe)
        workload.finish_binary(exe, command)
        exe.chmod(0o755)
        binaries[name] = exe
        file_input = source.name == "block.rs" or (not rust and source.parent.name != "workload")
        arguments[name] = [str(directory / "input.tsv")] if file_input else []
        records[name] = dict(source=str(source.relative_to(ROOT)), flags=flags,
                             source_sha256=log_ab.digest(source), binary_sha256=log_ab.digest(exe),
                             binary_bytes=exe.stat().st_size, file_argument=bool(arguments[name]),
                             compiler=log_ab.version(compiler, "--version"),
                             array_bounds=None if rust or name.startswith("previous_") else bounds)
        if ir is not None:
            records[name]["ir_sha256"] = log_ab.digest(ir)
            records[name]["compiler_sha256"] = log_ab.digest(compiler)

    add("text", "workload/Program.csxx", opts.compiler)
    add("block", "workload-block/Program.csxx", opts.compiler)
    add("block_control", "workload-block/Program.csxx", opts.compiler, False)
    add("span", "workload-span/Program.csxx", opts.compiler)
    add("rust", "workload/main.rs", "rustc")
    add("rust_reuse", "workload-span/reuse.rs", "rustc")
    add("rust_block", "workload-span/block.rs", "rustc")
    if opts.baseline:
        add("previous_block", "workload-block/Program.csxx", opts.baseline)
        add("previous_text", "workload/Program.csxx", opts.baseline)
    return binaries, records, arguments, env


def order(names, round_id):
    # One complete cycle visits every position in both directions.
    offset = (round_id // 2) % len(names)
    result = names[offset:] + names[:offset]
    return result[::-1] if round_id % 2 else result


def measure(directory, opts):
    programs, builds, args, env = build(directory, opts)
    data = directory / "input.tsv"
    info, expected = workload.generate(data, opts.rows)
    if (info["sha256"], info["sorted_output_sha256"]) != log_ab.FIXTURES[opts.rows]:
        raise ValueError("Request log fixture drift")
    samples = []
    names = list(programs)
    rounds = opts.groups * len(names) * 2
    for r in range(-opts.warmups, rounds):
        modes = ("empty", "workload") if r % 2 else ("workload", "empty")
        for mode in modes:
            for pos, name in enumerate(order(names, r)):
                sample = workload.sample(programs[name], mode, data, expected, env, args[name], cpu=True)
                samples.append(dict(phase="warmup" if r < 0 else "measured", round=r + 1,
                                    position=pos + 1, mode=mode, program=name, **sample))
    summary, profiles, elapsed = {}, {}, {}
    for name, program in programs.items():
        if not name.startswith("rust"):
            profiles[name] = log_ab.profile(directory, name, program, args[name], data, expected, env, opts.rows)
        elapsed[name] = [s["elapsed_ns"] for s in samples if s["program"] == name
                         and s["mode"] == "workload" and s["phase"] == "measured"]
        summary[name] = workload.summarize(samples, name, info)
        print(name, f"{median(elapsed[name])/1e6:.3f} ms", flush=True)
    if (profiles["block"]["workload"]["totals"]["alloc_count"] !=
            profiles["block_control"]["workload"]["totals"]["alloc_count"]):
        raise ValueError("bounds optimization changed the managed allocation count")
    pairs = {f"{a}_to_{b}": log_ab.paired(elapsed[a], elapsed[b])
             for a, b in (("block_control", "block"), ("previous_block", "block"),
                          ("previous_text", "text"), ("text", "block"),
                          ("rust_reuse", "block"), ("rust_reuse", "span"),
                          ("rust_block", "block"), ("rust_block", "span"))
             if a in programs}
    return dict(schema_version=1, case="log-v1-native", host=log_ab.host(), rows=info, rounds=rounds,
                warmups=opts.warmups, python=platform.python_version(),
                clang=log_ab.version(env.get("CSXX_CLANG", "clang"), "--version"),
                drivers={p: log_ab.digest(ROOT / p) for p in ("log_native.py", "log_ab.py", "workload.py")},
                builds=builds, summary=summary, paired_elapsed_reduction=pairs,
                profiles=profiles, samples=samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=log_ab.compiler_path, default="csxx")
    parser.add_argument("--baseline", type=log_ab.compiler_path)
    parser.add_argument("--rows", type=int, choices=sorted(log_ab.FIXTURES), default=1000000)
    parser.add_argument("--warmups", type=int, default=3)
    parser.add_argument("--groups", type=int, default=1)
    parser.add_argument("--output", type=Path, required=True)
    opts = parser.parse_args()
    if platform.system() not in ("Darwin", "Linux") or opts.groups < 1 or opts.warmups < 1:
        parser.error("use macOS or Linux with positive groups and warmups")
    with tempfile.TemporaryDirectory(prefix="CSharpX native log ") as work:
        result = measure(Path(work), opts)
    opts.output.parent.mkdir(parents=True, exist_ok=True)
    opts.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
