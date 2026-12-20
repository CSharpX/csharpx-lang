"""Check staged D and E policies, timer rejection and WAL recovery under both GC modes."""

import argparse
from contextlib import closing
from hashlib import sha256
import os
from pathlib import Path
import sqlite3
import subprocess
from tempfile import TemporaryDirectory

import probe
import stage


ADMISSION = '''
if (args.Length == 1 && args[0] == "drain")
{
    await DrainChecks.Check();
    return 0;
}
if (args.Length == 1 && args[0] == "timer")
{
    BurstChecks.Check();
    using var anchor = new SqliteConnection("admit.db");
    Notes.Initialize(anchor);
    var send = Channel.CreateBounded<string>(9);
    var receive = Channel.CreateBounded<long>(3);
    for (int i = 0; i < 3; i++)
    {
        send.Writer.TryWrite(null);
        send.Writer.TryWrite($"note {i}");
        send.Writer.TryWrite(null);
    }
    send.Writer.Complete();
    await Notes.ProcessAsync("admit.db", send.Reader, receive.Writer, false, false, true);
    for (int i = 1; i <= 3; i++)
        if (!receive.Reader.TryRead(out var row) || row != i) return 110;
    for (int i = 0; i < 5; i++)
    {
        var unused = Channel.CreateBounded<long>(1);
        try
        {
            await Notes.ProcessAsync("admit.db", send.Reader, unused.Writer,
                i == 0 || i == 2, i == 1 || i == 3, i < 2 || i == 4, i >= 2);
            return 111;
        }
        catch (ArgumentException error) {}
    }
    return 0;
}
bool testDrain = args.Length == 1 && args[0] == "faults";
'''


def edit(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"Expected one writer anchor {old!r}")
    return source.replace(old, new)


def check_timer_replay():
    report = dict(summary=dict(warmups=1), capture_sha256="1" * 64,
                  arrival=dict(rows=[[0, 0, 10, 50, i, "ok", i + 2] for i in range(4)]),
                  commits=[[1, 1, 1, -2, -1], [2, 2, 3, 20, 21], [3, 5, 1, 40, 41]])
    event = [2, 1, 11, 19]
    result = probe.summarize(report, [event, [3, -2, 22, 35]], True)
    if (result["burst_attempts"], result["ordinary_attempts"], result["rejected"]) != (1, 1, 1):
        raise ValueError("Unexpected timer accounting")
    for invalid, enabled in (([event], False), ([event, event], True), ([[1, 1, -5, -4]], True),
                             ([[2, 1, 9, 12]], True), ([[2, 1, 11, 22]], True), ([[3, 1, 25, 30]], True),
                             ([[3, 2, 19, 35]], True), ([[2, True, 12, 14]], True)):
        try:
            probe.summarize(report, invalid, enabled)
        except probe.sync.Failure:
            continue
        raise ValueError(f"Invalid timer record accepted {invalid}")


def check_pair(destination, drain_ready):
    a, b = stage.stage(destination, drain_ready)
    switch, enabled = (stage.DRAIN, stage.DRAIN_ENABLED) if drain_ready else (stage.SWITCH, stage.ENABLED)
    paths = {f.relative_to(a) for f in a.rglob("*") if f.is_file()}
    if paths != {f.relative_to(b) for f in b.rglob("*") if f.is_file()}:
        raise ValueError("Staged file lists differ")
    for path in paths:
        original = (stage.ROOT / path).read_bytes()
        expected = original.replace(switch, enabled) if path.as_posix() == stage.PROGRAM else original
        if (a / path).read_bytes() != original or (b / path).read_bytes() != expected:
            raise ValueError(f"Unexpected staged change to {path}")
    try:
        stage.stage(destination, drain_ready)
    except FileExistsError:
        pass
    else:
        raise ValueError("Reused an existing output directory")

    return b / "examples/StoreApi"


def prepare(root):
    check_pair(root / "drain", True)
    project = check_pair(root / "pair", False)
    writer = project / "Notes.csxx"
    source = writer.read_text(encoding="utf-8")
    print("Shared writer SHA-256", sha256(source.encode()).hexdigest())
    # Inject synthetic history in just one disposable writer. Observe the
    # actual timer branch, before the writer can have opened the database.
    source = edit(source, "bool cooling = burstWait", '''if (path == "admit.db") BurstChecks.Prime(burst, now, 36, 12);
                if (path == "drain.db")
                    for (int n = 0; n < 16; n++) window.Committed(now - 3 * Stopwatch.Frequency / 1000, now, 2, true);
                bool cooling = burstWait''')
    for elapsed in ("elapsed", "Stopwatch.GetTimestamp() - now"):
        marker = f"window.Waited({elapsed}, accepted);"
        source = edit(source, marker, '''if (path == "admit.db" || path == "drain.db")
                    {
                        if (db.IsOpen) throw new InvalidOperationException("Open handle before first timer.");
                        Console.WriteLine(accepted ? "timer accepted" : "timer rejected");
                    }
                    ''' + marker)
    source = edit(source, "if (remaining == 0) break;", '''if (path == "drain.db" && remaining == 15)
                                    Console.WriteLine("full prefix");
                                if (remaining == 0) break;''')
    begin = 'db.Execute("BEGIN IMMEDIATE");'
    source = edit(source, begin, '''string level = db.ExecuteScalar("PRAGMA main.synchronous");
                    if ((level != "2" && level != "3") || db.ExecuteScalar("PRAGMA main.journal_mode") != "wal" ||
                        int.Parse(db.ExecuteScalar("PRAGMA wal_autocheckpoint")) <= 0)
                        throw new InvalidOperationException("Expected durable WAL and automatic checkpoints.");
                    ''' + begin)
    writer.write_bytes(source.encode())
    fixture = (stage.ROOT / "tests/native/store_writer.csxx").read_text(encoding="utf-8")
    fixture = edit(fixture, "if (args.Length > 0)", ADMISSION + "if (args.Length > 0 && !testDrain)")
    for old in ("commands.Reader, replies.Writer, false, false", "burst.Reader, results.Writer, true, false",
                "feed.Reader, completed.Writer, true, false"):
        fixture = edit(fixture, old, old.rsplit(", ", 2)[0] + ", false, false, !testDrain, testDrain")
    (project / "Program.csxx").write_bytes(fixture.encode())
    for name in ("BurstChecks.csxx", "DrainChecks.csxx"):
        (project / name).write_bytes(Path(__file__).with_name(name).read_bytes())
    return project


def check(compiler):
    check_timer_replay()
    with TemporaryDirectory(prefix="StoreApi burst ") as tmp:
        root = Path(tmp)
        project = prepare(root)
        subprocess.run([compiler.resolve(), "build", project, "--release", "--no-cache"],
                       cwd=root, check=True, timeout=150)
        exe = project / "bin/Release" / ("StoreApi.exe" if os.name == "nt" else "StoreApi")
        for stress in ("0", "1"):
            for jobs, args, expected in ((2, ["timer"], "timer accepted"), (1, ["timer"], "timer rejected"),
                                         (3, ["drain"], "timer accepted"), (2, ["drain"], "timer rejected"),
                                         (64, [], "writer OK"), (64, ["faults"], "writer OK")):
                mode = args[0] if args else "burst"
                work = root / f"gc-{stress}-{jobs}-{mode}"
                work.mkdir()
                env = dict(os.environ, CSXX_GC_STRESS=stress, CSXX_WORKERS="1", CSXX_MAX_JOBS=str(jobs))
                out = subprocess.check_output([exe, *args], cwd=work, env=env, text=True, timeout=120)
                if mode == "drain":
                    expected = "\n".join([expected] * 2 + ["full prefix"] * 3)
                if out.strip() != expected:
                    raise ValueError(f"Expected {expected!r}, got {out!r}")
                database = work / {"timer": "admit.db", "drain": "drain.db"}.get(mode, "writer.db")
                with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
                    if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
                        raise ValueError("Database failed integrity check after reopen")
                    if mode in ("timer", "drain"):
                        values = range(3) if mode == "timer" else [
                            i for size in (1, 2, 3, -1, -2, 4, 12, 16, 33)
                            for i in range(1, (2 if size < 0 else size) + 1) if i != -size]
                        rows = [(i, f"note {v}", 1) for i, v in enumerate(values, 1)]
                        if db.execute("SELECT id, text, revision FROM notes ORDER BY id").fetchall() != rows:
                            raise ValueError("Acknowledgments differ from reopened data")
        print("Verified D and E admission, prefix draining, timer fallback, savepoints, commit failure and reopen.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    check(parser.parse_args().compiler)
