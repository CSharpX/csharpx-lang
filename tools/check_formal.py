"""Rebuild the Lean models, audit their assumptions and replay their cases natively."""

import argparse
from hashlib import sha256
from collections import Counter
import os
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory


FORMAL = Path(__file__).resolve().parents[1] / "formal"
LEAN_COMMIT = "797c613eb9b6d4ec95db23e3e00af9ac6657f24b"
MODELS = ("ByteView", "Collector", "TaskHeap", "TaskState", "NativeTransfer", "Contracts", "ScalarSpan",
          "ByteRange", "Decimal", "Packed", "PackedPrefix", "Dictionary", "Fifo",
          "RattleScalar", "RattleWords", "CommitBatch", "Program", "Elf", "PauseBudget",
          "WorkerStart", "FastSlice", "ThreadSlots", "BurstGate", "DrainGate", "ArrayCache",
          "LogRanges", "ShortKey")
ORACLES = ("Oracle.lean", "TaskHeapOracle.lean", "DecimalOracle.lean", "ByteRangeOracle.lean",
           "RuntimeOracle.lean", "LogOracle.lean")
NATIVE_ORACLES = {"heap": "CollectorOracle", "task": "TaskHeapOracle",
                  "taskstate": "TaskStateOracle", "decimal": "DecimalOracle",
                  "range": "ByteRangeOracle", "policy": "RuntimeOracle"}

# Exact copies from anthropics/rattle at 3237c1496bb7566637d2bacf51c67d8c984d4e56.
# The adapted ports in formal/ are audited as local source.
RATTLE = {
    "LICENSE": "a60eea817514531668d7e00765731449fe14d059d3249e0bc93b36de45f759f2",
    "NOTICE": "e6699580b60364a323427dfd10c4d63876ae3bf20819d0369d8484189d345cb9",
    "X86/Base/Prelude.lean": "afbc6cd311c51914431e5abcf806b6e7464e0c277a2f787265dde16626535375",
    "X86/Base/Bits.lean": "f53c8487c090d92af36c510c129bd27b01f66423928eb74b498d6c4a332faa96",
    "X86/Base/Lts.lean": "787f154b7cf04748162d1c9ee2f925782f417e81b2f5311eb688fbd5ff32d92f",
    "X86/Proofs/Reachable.lean": "b6d5de078ec889d7953ddfdcaa936bd2b4daacb45637106262090e47bac1e16e",
}


def run(directory, *command, env=None, stdin=None):
    result = subprocess.run(command, cwd=directory, input=stdin, env=env, encoding="utf-8",
                            capture_output=True, timeout=120)
    if result.returncode:
        details = result.stderr.strip() or result.stdout.strip()
        raise SystemExit(f"{command[0]} failed ({result.returncode})\n{details[-4000:]}")
    return result.stdout


def check_models(directory, lean):
    # Only freshly built local modules and the pinned toolchain are in scope.
    for name in ("lean-toolchain", "Audit.lean", *ORACLES, *(f"{m}.lean" for m in MODELS)):
        shutil.copyfile(FORMAL / name, directory / name)
    pin = (directory / "lean-toolchain").read_text(encoding="utf-8").strip().split(":v")[-1]
    env = dict(os.environ, LEAN_PATH=str(directory))
    version = run(directory, lean, "--version", env=env).strip()
    if not version.startswith(f"Lean (version {pin},") or f"commit {LEAN_COMMIT}," not in version:
        raise SystemExit(f"Expected Lean {pin}, commit {LEAN_COMMIT}. Found {version}")
    print(version)
    command = [lean, "-DwarningAsError=true"]
    for name, digest in RATTLE.items():
        source = (FORMAL / "third_party" / "rattle" / name).read_bytes()
        if sha256(source).hexdigest() != digest:
            raise SystemExit(f"Rattle source or notice changed: {name}")
        if not name.endswith(".lean"):
            continue
        dest = directory / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(source)
        run(directory, *command, "-Dexperimental.module=true", "-o",
            dest.with_suffix(".olean"), name, env=env)
    for name in MODELS:
        run(directory, *command, "-o", f"{name}.olean", f"{name}.lean", env=env)
    report = run(directory, *command, "Audit.lean", env=env).strip()
    if report != "Audited 270 theorems":
        raise SystemExit(f"Missing expected theorem audit. Received {report!r}")
    print(report)
    cases = []
    for name in ORACLES:
        rows = run(directory, *command, "--run", name, env=env).splitlines()
        cases.extend(row.split("\t") for row in rows)
    counts = Counter(command.split()[0] for command, _ in cases)
    if counts != {"add": 1352, "complete": 15, "copy": 1568, "dispose": 10, "heap": 4096, "index": 9,
                  "join": 1, "new": 10, "scalar": 121, "slice": 81, "take": 557,
                  "task": 7680, "taskstate": 3217, "worker": 1, "decimal": 2357, "wordcopy": 1568,
                  "range": 8065, "map": 456, "probe": 975, "policy": 10992, "gate": 2000,
                  "tail": 9, "tls": 32, "drain": 5104, "log": 36}:
        raise SystemExit(f"Unexpected Lean oracle coverage {counts}")
    policies = Counter(cmd.split()[1] for cmd, _ in cases if cmd.startswith("policy "))
    if policies != {"budget": 3465, "start": 990, "slots": 256, "cache": 5210,
                    "cap": 135, "key": 936}:
        raise SystemExit(f"Unexpected runtime policy coverage {policies}")
    for kind in (*NATIVE_ORACLES, "wordcopy", "map", "probe", "tail", "tls", "gate", "drain", "log"):
        commands = {cmd for cmd, _ in cases if cmd.startswith(kind + " ")}
        if len(commands) != counts[kind]:
            raise SystemExit(f"Duplicate {kind} oracle inputs")
    return cases


CONFIGURATIONS = (("4", "0"), ("1", "1"))


def replay(directory, program, cases, end=""):
    stdin = "".join(f"{command}\n" for command, _ in cases) + end
    for workers, stress in CONFIGURATIONS:
        settings = f"{Path(program).name} CSXX_WORKERS={workers} CSXX_GC_STRESS={stress}"
        env = dict(os.environ, CSXX_WORKERS=workers, CSXX_GC_STRESS=stress)
        actual = run(directory, program, env=env, stdin=stdin).splitlines()
        if len(actual) != len(cases):
            raise SystemExit(f"{settings} expected {len(cases)} lines, got {len(actual)}")
        for i, ((command, expected), got) in enumerate(zip(cases, actual), start=1):
            if got != expected:
                raise SystemExit(f"{settings} case {i} ({command}) expected {expected!r}, got {got!r}")
        print(f"Matched {len(cases)} native observations with {settings}")


def store_source():
    # Replay the actual pure predicates, independently of the clock,
    # transport, SQLite installation or the optional delay setting.
    notes = (FORMAL.parent / "examples/StoreApi/Notes.csxx").read_text(encoding="utf-8")
    source = (FORMAL / "StoreOracle.csxx").read_text(encoding="utf-8")
    for name in ("BurstGate", "DrainGate"):
        start = notes.index(f"internal static class {name}\n{{")
        end = notes.index("\n}", start) + 2
        source += "\n" + notes[start:end] + "\n"
    return source


def build(directory, compiler, name):
    env = dict(os.environ, CSXX_ARRAY_BOUNDS="1", CSXX_INLINE="1")
    return run(directory, compiler, "--no-cache", "build", name + ".csxx",
               "--release", "--print-path", env=env).strip()


def replay_logs(directory, compiler, cases):
    # Exercise the same executable as the multicore benchmark without
    # touching its cache or generating a million-line input.
    root = FORMAL.parent / "benchmarks/workload-vector"
    for name in ("Local", "Library"):
        (directory / name).mkdir()
        for path in (root / name).iterdir():
            if path.suffix in (".csxx", ".csxxproj"):
                shutil.copyfile(path, directory / name / path.name)
    program = run(directory, compiler, "--no-cache", "build", "Local",
                  "--release", "--print-path").strip()
    path = directory / "requests.tsv"
    for workers, stress in CONFIGURATIONS:
        env = dict(os.environ, CSXX_WORKERS=workers, CSXX_GC_STRESS=stress)
        settings = f"Local CSXX_WORKERS={workers} CSXX_GC_STRESS={stress}"
        for command, expected in cases:
            n, first, second, mode, wide, size = map(int, command.split()[1:])
            # Pairs of keys with the same length share the leading bytes.
            keys = {"r" * (4100 if wide and i == 0 else 6 + i % 9) + f"{i:02}": i
                    for i in range(18)}
            routes = list(keys)
            lines = [f"{routes[i % 18]}\t{'x' if i+1 in (first, second) else '200'}\t11\t5"
                     for i in range(n)]
            newline = "\r\n" if mode == 1 else "\n"
            text = newline.join(lines) + (newline if n and mode != 2 else "")
            path.write_bytes(text.encode("ascii"))
            args = [program, str(path), str(size)]
            if size == 17:
                args.append("--copy-route")
            out = subprocess.run(args, cwd=directory, env=env, capture_output=True,
                                 encoding="utf-8", timeout=30)
            if out.returncode == 2 and not out.stdout:
                got = out.stderr.removesuffix("\n")
            elif out.returncode == 0 and not out.stderr:
                rows = []
                for row in out.stdout.splitlines():
                    route, *fields = row.split("\t")
                    rows.append((keys[route], fields))
                got = "ok" + "".join(f" {key}/{'/'.join(fields)}" for key, fields in sorted(rows))
            else:
                raise SystemExit(f"{settings} {command} unexpected result {out!r}")
            if got != expected:
                raise SystemExit(f"{settings} {command} expected {expected!r}, got {got!r}")
        print(f"Matched {len(cases)} native observations with {settings}")


def check_native(directory, compiler, cases):
    shutil.copyfile(FORMAL / "Oracle.csxx", directory / "Oracle.csxx")
    program = build(directory, compiler, "Oracle")
    ir = (directory / "obj/Release/Oracle.ll").read_text(encoding="utf-8")
    slots = ("call ptr @csxx_pending_slot()", "call ptr @csxx_due_slot()")
    if not all(op in ir for op in (*slots, "icmp ule i32", "presplitcoroutine")):
        raise SystemExit("Oracle does not exercise optimized slices, worker TLS and suspension")
    for body in ir.split("\ndefine ")[1:]:
        function = body.partition("\n}")[0]
        if "presplitcoroutine" in function and any(op in function for op in slots):
            raise SystemExit("Coroutine unexpectedly reuses a thread-local address")
    groups = {key: [] for key in NATIVE_ORACLES}
    groups.update(gate=[], drain=[], log=[])
    managed = []
    for case in cases:
        kind = case[0].split()[0]
        groups.get(kind, managed).append(case)
    replay(directory, program, managed, "end\n")
    (directory / "StoreOracle.csxx").write_text(store_source(), encoding="utf-8")
    replay(directory, build(directory, compiler, "StoreOracle"), groups["gate"] + groups["drain"], "end\n")
    replay_logs(directory, compiler, groups["log"])
    libraries = [] if os.name == "nt" else ["-pthread", "-lm"]
    for kind, name in NATIVE_ORACLES.items():
        binary = directory / (name + (".exe" if os.name == "nt" else ""))
        run(directory, os.environ.get("CSXX_CLANG", "clang"), "-std=c11", "-O2",
            FORMAL / (name + ".c"), "-o", binary, *libraries)
        replay(directory, binary, groups[kind])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lean", default="lean", help="Path to the pinned Lean 4 executable")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--compiler", type=Path, help="Path to a freshly built csxx")
    mode.add_argument("--lean-only", action="store_true", help="Skip native replay")
    args = parser.parse_args()
    lean = shutil.which(args.lean)
    if not lean:
        raise SystemExit("Missing Lean executable. See formal/README.md for the required toolchain.")
    with TemporaryDirectory(prefix="csxx-formal-") as temp:
        directory = Path(temp)
        cases = check_models(directory, Path(lean).absolute())
        if args.lean_only:
            print(f"Generated {len(cases)} cases. Native replay skipped.")
        else:
            check_native(directory, args.compiler.resolve(), cases)


if __name__ == "__main__":
    main()
