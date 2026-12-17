"""Stage and measure the writer-local INSERT argument array, without HTTP."""

import argparse
from contextlib import closing
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import sqlite3
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TARGET = ROOT / "target"
EXE = ".exe" if os.name == "nt" else ""
NOTES = ROOT / "examples/StoreApi/Notes.csxx"
ROUTE = ROOT / "examples/CSharpX.Routing/RouteResult.csxx"
FAULTS = ROOT / "tests/native/store_writer.csxx"
SIGNATURE = "Change(SqliteConnection db, string id, string text, string version"
SAMPLES = ("雪🚀" * 512, "x", "O'Reilly \"quoted\" \\", "e\u0301 Ω", "a\0b")


def substitute(source, before, after, count=1):
    if source.count(before) != count:
        raise ValueError(f"Expected {count} occurrences of {before!r} in Notes.csxx")
    return source.replace(before, after)


def reuse(source):
    source = substitute(source, "var results = new long[16];",
                        "var results = new long[16];\n            var insert = new string[1];")
    # Both Change and IsolatedChange have the same trailing name and arguments.
    source = substitute(source, SIGNATURE + ")", SIGNATURE + ", string[] insert)", 2)
    source = substitute(source, "Change(db, id, text, version);",
                        "Change(db, id, text, version, insert);", 3)
    return substitute(source, '''            if (db.Execute("INSERT INTO notes(text) VALUES (?)", new string[] { text }) != 1)
                return -2;
            return db.LastInsertRowId;''', '''            insert[0] = text;
            try
            {
                if (db.Execute("INSERT INTO notes(text) VALUES (?)", insert) != 1)
                    return -2;
                return db.LastInsertRowId;
            }
            finally { insert[0] = null; }''')


def guarded(source):
    # Only the separate fault-injection executable gets this observation.
    signature = "private static long " + SIGNATURE + ", string[] insert)"
    return substitute(source, signature, signature + '''
    {
        try { return Apply(db, id, text, version, insert); }
        finally
        {
            if (insert[0] != null)
                throw new InvalidOperationException("retained INSERT parameter");
        }
    }

    ''' + signature.replace(" Change(", " Apply("))


def stage(output):
    output = output.resolve()
    if TARGET.resolve() not in output.parents:
        raise ValueError("Use a fresh directory under target")
    original = NOTES.read_bytes()
    newline = "\r\n" if b"\r\n" in original else "\n"
    text = original.decode().replace(newline, "\n")
    candidate = reuse(text)
    audit = guarded(candidate)
    program = (HERE / "Program.csxx").read_bytes()
    route = ROUTE.read_bytes()
    faults = FAULTS.read_bytes()
    output.mkdir(parents=True)
    for name, notes, main in (("A", original, program),
                              ("M", candidate.replace("\n", newline).encode(), program),
                              ("guard", audit.replace("\n", newline).encode(), faults)):
        folder = output / name
        folder.mkdir()
        (folder / "Notes.csxx").write_bytes(notes)
        (folder / "RouteResult.csxx").write_bytes(route)
        (folder / "Program.csxx").write_bytes(main)
        (folder / "Writer.csxxproj").write_bytes(b'<Project Sdk="CSharpX.Sdk" />\n')


def verify_db(path, count):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
            raise ValueError("SQLite integrity_check failed")
        if db.execute("PRAGMA journal_mode").fetchone() != ("wal",):
            raise ValueError("Expected WAL mode")
        rows = db.execute("SELECT id, text, revision FROM notes ORDER BY id")
        for i in range(count):
            if rows.fetchone() != (i + 1, f"{i}:{SAMPLES[i % len(SAMPLES)]}", 1):
                raise ValueError(f"Missing or incorrect committed row {i + 1}")
        if rows.fetchone() is not None:
            raise ValueError("Unexpected extra committed row")


def writer_counts(profile):
    events = profile["events"]
    heaps = [e for e in events if e["type"] == "heap"]
    if profile["schema"] != 1 or sorted(h["heap_id"] for h in heaps) != [0, 1]:
        raise ValueError("Expected exactly the input producer and one writer heap")
    writer = next(h for h in heaps if h["heap_id"] == 1)
    if writer["allocated_bytes"] + writer["transferred_in"] != (
            writer["reclaimed_bytes"] + writer["disposed_bytes"] + writer["transferred_out"]):
        raise ValueError("Writer heap accounting mismatch")
    return {key: writer[key] for key in ("alloc_count", "allocated_bytes", "collections",
                                         "peak_bytes", "reused_bytes")}


def environment(output):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CSXX_GC_", "CSXX_SQLITE_"))}
    env.update(CSXX_CACHE_DIR=str(output / "cache"), CSXX_WORKERS="1", CSXX_MAX_JOBS="64",
               CSXX_BUILD_TRACE="0")
    return env


def build(compiler, folder, env):
    subprocess.run([compiler, "build", ".", "--release"], cwd=folder, env=env,
                   check=True, timeout=180)
    return folder / "bin" / "Release" / ("Writer" + EXE)


def run(compiler, output, count):
    if not 16 <= count <= 4096 or count % 16:
        raise ValueError("Use 16 to 4096 inserts in complete groups of 16")
    compiler = compiler.resolve(strict=True)
    output = output.resolve()
    stage(output)
    env = environment(output)
    result = {"platform": platform.platform(), "compiler_sha256": sha256(compiler.read_bytes()).hexdigest(),
              "probe_sha256": sha256(Path(__file__).read_bytes()).hexdigest(),
              "count": count, "inputs": {}, "normal": {}, "stress": {}}
    for name in ("A", "M", "guard"):
        folder = output / name
        result["inputs"][name] = {p.name: sha256(p.read_bytes()).hexdigest()
                                  for p in sorted(folder.glob("*.csxx*"))}
        binary = build(compiler, folder, env)
        for mode in ("normal", "stress"):
            work = folder / mode
            work.mkdir()
            settings = dict(env, CSXX_GC_STRESS="1" if mode == "stress" else "0")
            command = [binary]
            if name != "guard":
                settings["CSXX_GC_PROFILE"] = str(work / "gc.json")
                command.append(str(count))
            completed = subprocess.run(command, cwd=work, env=settings, capture_output=True,
                                       timeout=120)
            expected = b"writer OK" if name == "guard" else b"insert OK"
            if completed.returncode or completed.stdout.strip() != expected or completed.stderr:
                raise ValueError(f"{name}/{mode} failed: {completed}")
            if name == "guard":
                result[mode][name] = "passed"
            else:
                verify_db(work / "notes.db", count)
                result[mode][name] = writer_counts(json.loads((work / "gc.json").read_bytes()))
    for mode in ("normal", "stress"):
        rows = result[mode]
        rows["saved"] = {key: rows["A"][key] - rows["M"][key]
                         for key in ("alloc_count", "allocated_bytes")}
    report = json.dumps(result, indent=2) + "\n"
    (output / "report.json").write_text(report, encoding="utf-8")
    print(report, end="")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=TARGET / "release" / ("csxx" + EXE))
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--count", type=int, default=1024)
    args = parser.parse_args()
    run(args.compiler, args.output, args.count)
