"""Compare two trusted host SDKs on the same immutable sources and locked inputs."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

from package_managers import TARGETS
from sdk_artifacts import (ROOT, clean_env, digest, host, require, unpack_editor, unpack_sdk,
                           write_json)

CONTRACT = json.loads((ROOT / "tests/sdk/contract.json").read_bytes())
EXAMPLES = ("FrameInspector", "StoreApi", "OrdersApi", "CSharpX.Routing", "AbiProbe")
IGNORE = shutil.ignore_patterns("bin", "obj")
CACHE_STAGES = ("frontend", "object", "runtime", "link")
CACHE_MODES = {"cold": "miss", "warm": "hit", "uncached": "disabled"}


def run(cwd, env, *args, status=0, timeout=180):
    result = subprocess.run(args, cwd=cwd, env=env, capture_output=True,
                            encoding="utf-8", timeout=timeout)
    require(result.returncode == status,
            f"{args} exited {result.returncode}, expected {status}\n{result.stdout}\n{result.stderr}")
    return result


def subset(actual, expected, field="response"):
    """Allow additive JSON fields. Reject changed types, values and list order."""
    require(type(actual) is type(expected), f"Changed type at {field}")
    if isinstance(expected, dict):
        for key, value in expected.items():
            require(key in actual, f"Missing {field}.{key}")
            subset(actual[key], value, f"{field}.{key}")
    elif isinstance(expected, list):
        require(len(actual) == len(expected), f"Changed length at {field}")
        for i, item in enumerate(expected):
            subset(actual[i], item, f"{field}[{i}]")
    else:
        require(actual == expected, f"Changed {field}: {actual!r} != {expected!r}")


def sources(path):
    return {p.relative_to(path).as_posix(): digest(p) for p in path.rglob("*")
            if p.is_file() and not {"bin", "obj"}.intersection(p.relative_to(path).parts)}


def executable(result, profile, published=False):
    data = json.loads(result.stdout)
    subset(data, {"schema": 1, "profile": profile})
    path = Path(data["executable"])
    require(path.is_absolute() and path.is_file(), f"Missing binary {data}")
    if published:
        require(path.parent.samefile(data["output"]), "Wrong publish directory")
    return path


def seed(previous, root, env):
    root.mkdir()
    for name in EXAMPLES:
        shutil.copytree(previous.root / "examples" / name, root / name, ignore=IGNORE)
    csxx = previous.compiler
    core = "packages/Core.1.0.0.csxxpkg"
    bridge = "packages/Bridge.1.0.0.csxxpkg"
    for lib in ("Core", "Bridge"):
        run(root, env, csxx, "new", "--lib", lib)
        if lib == "Bridge":
            run(root, env, csxx, "add", core, "--project", lib)
            (root / "Bridge/Library.csxx").write_text(
                "public static class Bridge { public static int Answer() => CoreLibrary.Add(40, 2); }\n",
                encoding="utf-8")
        run(root, env, csxx, "pack", lib, "--version", "1.0.0", "--output", "packages")
    run(root, env, csxx, "new", "Consumer")
    run(root, env, csxx, "add", bridge, "--project", "Consumer")
    (root / "Consumer/Program.csxx").write_text(
        'System.Console.WriteLine(Bridge.Answer());\nreturn args.Length;\n', encoding="utf-8")
    run(root, env, csxx, "restore", "Consumer")
    lock = json.loads((root / "Consumer/csxx.lock").read_bytes())
    expected = [{"name": name, "version": "1.0.0", "sha256": digest(root / path),
                 "dependencies": deps}
                for name, path, deps in [("Bridge", bridge, ["Core@1.0.0"]), ("Core", core, [])]]
    subset(lock, {"format": 1, "packages": expected})
    return sources(root)


def verify_cli(sdk, root, env):
    csxx = sdk.compiler
    for command, flags in CONTRACT["commands"].items():
        usage = run(root, env, csxx, command, "--help").stdout
        present = set(re.findall(r"--[a-z][a-z-]*", usage))
        missing = set(flags) - present
        require(not missing, f"Removed {command} flags {missing}")
    run(root, env, csxx, "no-such-command", status=2)
    doctor = json.loads(run(root, env, csxx, "doctor", "--json").stdout)
    subset(doctor, {"schema": 1, "ok": True, "csxx": {"version": sdk.version},
                    "clang": {"required": True, "available": True},
                    "headers": {"status": "passed"}, "link": {"status": "passed"}})
    for code, text in CONTRACT["diagnostics"].items():
        source = root / "Invalid.csxx"
        source.write_text(text + "\n", encoding="utf-8")
        res = run(root, env, csxx, "build", source, "--json", status=1)
        require(res.stdout == "" and re.search(rf":1:\d+: error {code}:", res.stderr),
                f"Diagnostic drift for {code}: {res}")
        source.unlink()
    return {"clang": doctor["clang"]["version"], "diagnostics": sorted(CONTRACT["diagnostics"]),
            "commands": sorted(CONTRACT["commands"])}


def verify_lock(sdk, root, env):
    csxx = sdk.compiler
    lock = root / "Consumer/csxx.lock"
    before = lock.read_bytes()
    run(root, env, csxx, "restore", "Consumer", "--locked")
    require(lock.read_bytes() == before, "Locked restore rewrote the lock")
    run(root, env, csxx, "check", "Consumer")
    require(run(root, env, csxx, "run", "Consumer", "--", "first", "second",
                status=2).stdout == "42\n", "Transitive package result or argument forwarding changed")
    result = run(root, env, csxx, "test", "Core")
    require(result.stdout == "PASS CoreLibrary.TestAdd\n", "Library test behavior changed")
    rows = json.loads(run(root, env, csxx, "symbols", "Consumer").stdout)
    method = next(row for row in rows if row["owner"] == "CoreLibrary" and row["name"] == "Add")
    require(set(CONTRACT["symbols"]) <= method.keys() and Path(method["file"]).is_file()
            and method["line"] > 0 and method["column"] > 0, "Incomplete symbol record")
    subset(method, {"kind": "method", "type": "int",
                    "params": [{"name": "left", "type": "int"}, {"name": "right", "type": "int"}]})
    # A fresh consumer must reject both a bad lock and altered package contents.
    # Keep the successful consumer intact for the source reproducibility check.
    negative = root.parent / (root.name + "-bad")
    shutil.copytree(root / "Consumer", negative / "Consumer", ignore=IGNORE)
    shutil.copytree(root / "packages", negative / "packages")
    other = negative / "Consumer/csxx.lock"
    broken = json.loads(before)
    broken["packages"][0]["sha256"] = "0" * 64
    other.write_text(json.dumps(broken), encoding="utf-8")
    saved = other.read_bytes()
    run(negative, env, csxx, "restore", "Consumer", "--locked", status=1)
    require(other.read_bytes() == saved, "Failed restore mutated the lock")
    other.write_bytes(before)
    with (negative / "packages/Core.1.0.0.csxxpkg").open("ab") as out:
        out.write(b" ")
    invalid = run(negative, env, csxx, "restore", "Consumer", "--locked", status=1)
    require("SHA-256" in invalid.stderr and other.read_bytes() == before, "Changed package accepted")
    return digest(lock)


def validate_cache(triple, name, mode, hits, stages):
    """Check the host that produced the report, even when reviewing it elsewhere."""
    require(triple in TARGETS.values(), f"Unknown cache host {triple}")
    expected = dict.fromkeys(CACHE_STAGES, CACHE_MODES[mode])
    # Windows has no linker dependency manifest. Object caching is still required.
    if triple == TARGETS["windows"]:
        expected["link"] = "disabled"
    require(stages == expected, f"{name} {mode} on {triple}: expected {expected}, got {stages}")
    required = {key for key, value in expected.items() if value == "hit"}
    require(isinstance(hits, list) and hits == sorted(set(hits))
            and (set(hits) <= {"parse"} if mode == "cold" else set(hits) == required),
            f"Invalid {mode} cache hits for {name} on {triple}: {hits}")


def cache_step(entries, triple, name, mode):
    parsed, hits, stages = set(), set(), {}
    for row in entries:
        stage, status = row["stage"], row["status"]
        require(status != "write_failed", f"Cache write failed for {name}: {row}")
        if stage in CACHE_STAGES:
            require(stage not in stages, f"Duplicate {stage} record for {name} in {mode} build")
            stages[stage] = status
        # Discovery may request one standard library file twice. Only count
        # parse hits following a miss for that same file in this invocation.
        if stage == "parse" and status == "miss":
            parsed.add(row["file"])
        if status == "hit":
            if mode == "cold":
                require(stage == "parse" and row["file"] in parsed,
                        f"Unexpected external hit in cold build: {row}")
            hits.add(stage)
    hits = sorted(hits)
    validate_cache(triple, name, mode, hits, stages)
    return hits, stages


def replay(sdk, work, seed_root, original):
    root = work / "source"
    shutil.copytree(seed_root, root, ignore=IGNORE)
    env = clean_env(work / "home")
    csxx = sdk.compiler
    report = verify_cli(sdk, root, env)
    report["lock_sha256"] = verify_lock(sdk, root, env)
    report["cache"] = {}
    triple = host()
    for name in ("FrameInspector", "StoreApi", "OrdersApi"):
        steps = {"stages": {}}
        cache = work / f"{name}-cache"
        trace_env = dict(env, CSXX_BUILD_TRACE="1", CSXX_CACHE_DIR=str(cache))
        for mode in CACHE_MODES:
            options = ["--no-cache"] if mode == "uncached" else []
            result = run(root, trace_env, csxx, "build", name, "--json", "--release", *options)
            binary = executable(result, "Release")
            entries = [json.loads(line[len("csxx-trace "):]) for line in result.stderr.splitlines()
                       if line.startswith("csxx-trace ")]
            steps[mode], steps["stages"][mode] = cache_step(entries, triple, name, mode)
            if name == "FrameInspector":
                require(run(root, env, binary).stdout == CONTRACT["frame"], "Frame output changed")
            else:
                dest = work / mode / binary.name
                dest.parent.mkdir(exist_ok=True)
                shutil.copy2(binary, dest)
        report["cache"][name] = steps
    tests = run(root, env, csxx, "test", "FrameInspector").stdout.splitlines()
    require(len(tests) >= 5 and all(line.startswith("PASS ") for line in tests), "Frame tests failed")
    built = executable(run(root, env, csxx, "build", "Consumer", "--json"), "Debug")
    printed = run(root, env, csxx, "build", "Consumer", "--print-path").stdout.strip()
    require(built.samefile(printed), "Build path and JSON disagree")
    published = executable(run(root, env, csxx, "publish", "Consumer", "--json"), "Release", True)
    require(run(root, env, published).stdout == "42\n", "Standalone output changed")
    abi = json.loads(run(root, env, csxx, "abi", "AbiProbe", "--struct", "Packet").stdout)
    subset(abi, CONTRACT["packet"])
    report["header"] = [line for line in run(root, env, csxx, "emit-header", "AbiProbe").stdout.splitlines()
                        if line.endswith(";")]
    require(report["header"] and run(root, env, csxx, "run", "AbiProbe", "--release").stdout
            == "ABI calls passed\n", "Native C calls changed")
    require(sources(root) == original, f"{sdk.version} mutated previous SDK inputs")
    return report


def verify(args):
    require(not args.output or not args.output.exists(), "Use a new upgrade report path")
    with TemporaryDirectory(prefix="cx-up-") as folder:
        work = Path(folder).resolve()
        previous = unpack_sdk(args.previous, work / "a")
        candidate = unpack_sdk(args.candidate, work / "b")
        require(previous.version != candidate.version, "Specify two distinct SDK releases")
        editors = [unpack_editor(args.previous_editor, work / "e1", previous.version),
                   unpack_editor(args.editor, work / "e2", candidate.version)]
        seed_root = work / "seed"
        original = seed(previous, seed_root, clean_env(work / "seed-home"))
        report = {"schema": 1, "host": host(), "previous": previous.identity(),
                  "candidate": candidate.identity(), "sources": original, "replays": {},
                  "editors": {previous.version: digest(args.previous_editor),
                              candidate.version: digest(args.editor)}, "lsp": []}
        sdks = (previous, candidate)
        for i, sdk in enumerate(sdks):
            print(f"Replaying {previous.version} sources with {sdk.version}", flush=True)
            report["replays"][sdk.version] = replay(sdk, work / f"r{i}", seed_root, original)
            for j, server in enumerate(editors):
                root = work / f"lsp{i}{j}"
                run(work, clean_env(root / "home"), "node", ROOT / "editors/vscode/test/upgrade.js",
                    server, sdk.compiler, root / "workspace")
                report["lsp"].append({"editor": sdks[j].version, "compiler": sdk.version})
        old, new = report["replays"].values()
        for key in ("lock_sha256", "header"):
            require(old[key] == new[key], f"Incompatible {key} after upgrade")
        require(original == sources(seed_root), "Modified the baseline sources")
        if args.rollback:
            env = clean_env(work / "rollback-home")
            status = run(work, env, sys.executable, "-B", ROOT / "tools/verify_backend_rollback.py",
                         previous.root, candidate.root, "--replays", work, timeout=720)
            report["rollback"] = status.stdout.splitlines()
            print(status.stdout, end="")
        if args.output:
            write_json(args.output, report)
        print(f"{previous.version} -> {candidate.version} on {host()}: "
              "CLI, locked inputs, cache, ABI and four editor combinations passed.")
        return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path, help="Previous native SDK ZIP")
    parser.add_argument("candidate", type=Path, help="Candidate native SDK ZIP")
    parser.add_argument("--previous-editor", required=True, type=Path, help="Previous VSIX")
    parser.add_argument("--editor", required=True, type=Path, help="Candidate VSIX")
    parser.add_argument("--rollback", action="store_true", help="Also run SQLite and PostgreSQL rollback")
    parser.add_argument("--output", type=Path)
    verify(parser.parse_args())
