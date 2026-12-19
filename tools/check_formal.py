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
MODELS = ("ByteView", "Collector", "TaskHeap", "TaskState", "Contracts", "ScalarSpan",
          "ByteRange", "Decimal", "Packed", "PackedPrefix", "Dictionary", "Fifo",
          "RattleScalar", "RattleWords", "CommitBatch", "Program", "Elf", "PauseBudget",
          "WorkerStart", "FastSlice", "ThreadSlots", "BurstGate")
ORACLES = ("Oracle.lean", "TaskHeapOracle.lean", "DecimalOracle.lean", "ByteRangeOracle.lean",
           "RuntimeOracle.lean")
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
    if report != "Audited 219 theorems":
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
                  "range": 8065, "map": 456, "probe": 975, "policy": 4711, "gate": 2000,
                  "tail": 9, "tls": 32}:
        raise SystemExit(f"Unexpected Lean oracle coverage {counts}")
    policies = Counter(cmd.split()[1] for cmd, _ in cases if cmd.startswith("policy "))
    if policies != {"budget": 3465, "start": 990, "slots": 256}:
        raise SystemExit(f"Unexpected runtime policy coverage {policies}")
    for kind in (*NATIVE_ORACLES, "wordcopy", "map", "probe", "tail", "tls", "gate"):
        commands = {cmd for cmd, _ in cases if cmd.startswith(kind + " ")}
        if len(commands) != counts[kind]:
            raise SystemExit(f"Duplicate {kind} oracle inputs")
    return cases


def replay(directory, program, cases, end=""):
    stdin = "".join(f"{command}\n" for command, _ in cases) + end
    for workers, stress in (("4", "0"), ("1", "1")):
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
    # Replay the actual pure predicate, independently of the clock,
    # transport, SQLite installation or the optional delay setting.
    notes = (FORMAL.parent / "examples/StoreApi/Notes.csxx").read_text(encoding="utf-8")
    start = notes.index("internal static class BurstGate\n{")
    end = notes.index("\n}", start) + 2
    return (FORMAL / "StoreOracle.csxx").read_text(encoding="utf-8") + "\n" + notes[start:end] + "\n"


def build(directory, compiler, name):
    env = dict(os.environ, CSXX_ARRAY_BOUNDS="1", CSXX_INLINE="1")
    return run(directory, compiler, "--no-cache", "build", name + ".csxx",
               "--release", "--print-path", env=env).strip()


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
    groups["gate"] = []
    managed = []
    for case in cases:
        kind = case[0].split()[0]
        groups.get(kind, managed).append(case)
    replay(directory, program, managed, "end\n")
    (directory / "StoreOracle.csxx").write_text(store_source(), encoding="utf-8")
    replay(directory, build(directory, compiler, "StoreOracle"), groups["gate"], "end\n")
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
