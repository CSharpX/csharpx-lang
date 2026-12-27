"""Count WAL sync calls in a private fixed-rate StoreApi run, independent of admission policy."""

import argparse
from bisect import bisect_left
from hashlib import sha256
import json
from pathlib import Path
import platform
import struct
import sys
from tempfile import TemporaryDirectory
from typing import NamedTuple

import analyze_store_tail as tail
import store_arrivals as fixed
import store_sync as storage
from backend_soak import ROOT, Failure, database_location, database_workspace, digest, require
from store_writer_probe import replace, serialize


class Commit(NamedTuple):
    batch_id: int
    first_id: int
    count: int
    commit_ns: int
    committed_ns: int


# Reuse the VFS unchanged. Only the serial writer appends to this second
# buffer. Keep enough information to join each COMMIT to its HTTP replies.
HEADER = f"""#include <csxx.h>
#include <stdio.h>
enum {{ MAX_WRITES = {storage.CAPACITY} }};
static int64_t batch_count, commits[MAX_WRITES][4];
"""
HOOKS = """
void SyncBegin(int64_t id, int32_t count) {
    if (batch_count < MAX_WRITES) {
        int64_t *row = commits[batch_count];
        row[0] = id;
        row[1] = count;
        row[2] = csxx_timestamp();
    }
    StorageBegin();
}
void SyncEnd(void) {
    StorageEnd();
    if (batch_count < MAX_WRITES) commits[batch_count][3] = csxx_timestamp();
    ++batch_count;
}
int32_t SyncFinish(void) {
    if (StorageFinish() != 0) return 1;
    FILE *f = open_probe_output("commits.bin");
    if (!f) return 1;
    size_t n = (size_t)batch_count;
    int ok = fwrite(commits, sizeof commits[0], n, f) == n;
    return fclose(f) != 0 || !ok;
}
"""
DECLARATIONS = """using System.Runtime.InteropServices;
static class SyncProbe
{
    [DllImport("__Internal")]
    public static extern int StorageStart();
    [DllImport("__Internal")]
    public static extern void SyncBegin(long firstId, int count);
    [DllImport("__Internal")]
    public static extern void SyncEnd();
    [DllImport("__Internal")]
    public static extern int SyncFinish();
}
"""


def prepare(work, project):
    source = work / "source"
    source.mkdir()
    paths = fixed.sources(project)
    # fixed.build_application always uses this checkout's routing library.
    # Refuse to silently ignore a different staged sibling.
    routing = project.resolve().parent / "CSharpX.Routing"
    if routing.exists():
        expected = {p.name: digest(p) for name, p in paths.items() if name.startswith("CSharpX.Routing/")}
        require(expected == {p.name: digest(p) for p in routing.iterdir() if p.suffix in (".csxx", ".csxxproj")},
                "sync", "Staged routing library differs from the driver checkout")
    for name, path in paths.items():
        if name.startswith("StoreApi/"):
            (source / path.name).write_bytes(path.read_bytes())
    edits = [
        ("StoreApi.csxxproj", "<ItemGroup>", '<ItemGroup>\n    <NativeCompile Include="sync_counts.c" />'),
        ("Program.csxx", "using var anchor =", "if (SyncProbe.StorageStart() != 0) return 1;\n    using var anchor ="),
        ("Program.csxx", "await processing;\n    return 0;", "await processing;\n    return SyncProbe.SyncFinish();"),
        ("Notes.csxx", 'db.Execute("COMMIT");', """SyncProbe.SyncBegin(results[0], count);
                        try { db.Execute("COMMIT"); }
                        finally { SyncProbe.SyncEnd(); }"""),
    ]
    for name, old, new in edits:
        path = source / name
        path.write_bytes(replace(path.read_text(encoding="utf-8"), old, new).encode())
    with (source / "SyncProbe.csxx").open("xb") as out:
        out.write(DECLARATIONS.encode())
    # The arrival driver stages project files and .csxx sources only.
    helper = work / "StoreApi/sync_counts.c"
    helper.parent.mkdir()
    helper.write_bytes(HEADER.encode() + storage.HELPER.read_bytes() + HOOKS.encode())
    return source, dict(original_sha256={k: digest(p) for k, p in paths.items()},
                        helper_sha256=digest(helper), probe_sha256=digest(Path(__file__)))


def validate(report, commits, samples):
    """Check both enclosing writer times and the independent native SQL trace."""
    settings = report["settings"]
    require(report["complete"] and "error" not in report and settings["sqlite_tail"]
            and not settings["passive_checkpoint"], "sync", "Expected a complete traced write run")
    trace = storage.validate(commits, samples)
    sql = report["sqlite_trace"]["groups"]["commit"]
    clients, epoch = settings["clients"], report["epoch_ns"]
    seed_start, seed_end = (t - epoch for t in report["seed_ns"])
    require(len(commits) == sql["calls"] > clients and
            seed_start <= commits[0].commit_ns <= sql["first_ns"] - epoch <= samples[0].first_ns and
            commits[0].committed_ns <= seed_end <= 0, "sync", "Incorrect commit count or warmup clock")
    rows = sorted(map(fixed.Row._make, report["rows"]), key=lambda r: r.note_id)
    first = 1
    for i, b in enumerate(commits):
        require(all(type(v) is int for v in b) and b.batch_id == i + 1 and
                b.first_id == first and 1 <= b.count <= 16 and
                (not i or commits[i - 1].committed_ns <= b.commit_ns),
                "sync", "Inconsistent group order, size or timing")
        if i < clients:
            require(b.count == 1 and b.committed_ns <= 0, "sync", "Invalid serial warmup")
        else:
            offset = first - clients - 1
            require(all(r.issue_ns <= b.commit_ns <= b.committed_ns <= r.end_ns
                        for r in rows[offset:offset + b.count]), "sync", "COMMIT outside HTTP request")
        first += b.count
    require(first == report["sqlite"]["rows"] + 1, "sync", "Incorrect number of committed writes")
    for start, duration, _, count in sql["slowest"]:
        start -= epoch
        i = bisect_left(commits, start + duration, key=lambda b: b.committed_ns)
        require(i < len(commits) and commits[i].count == count and
                commits[i].commit_ns <= start <= samples[i].first_ns <= samples[i].last_ns <= start + duration,
                "sync", "VFS sample disagrees with native COMMIT")
    require(sum(s.last_ns - s.first_ns for s in samples) <= sql["total_ns"] <=
            sum(b.committed_ns - b.commit_ns for b in commits), "sync", "Invalid total COMMIT time")
    return trace


def evidence(report, commits, samples, provenance):
    trace = validate(report, commits, samples)
    clients = report["settings"]["clients"]
    measured = samples[clients:]
    summary = dict(warmups=clients, writes=len(report["rows"]), commits=len(measured),
                   wal_sync_calls=sum(s.wal_sync_calls for s in measured),
                   multi_wal_sync_commits=sum(s.wal_sync_calls > 1 for s in measured),
                   db_sync_calls=sum(s.db_sync_calls for s in measured),
                   wal_sync_ns=sum(s.wal_sync_ns for s in measured),
                   max_commit_wal_ns=max(s.wal_sync_ns for s in measured),
                   scheduled=report["summary"]["scheduled"])
    return dict(schema="store-sync-counts-v1", **provenance, arrival=report, storage=trace,
                commit_columns=list(Commit._fields), commits=commits, summary=summary,
                capture_sha256=sha256(serialize([report, commits, samples])).hexdigest())


DEFAULTS = dict(rate=1200, seconds=15, clients=32, workers=4, slots=64, backlog=None)


def run(args, work, source, provenance):
    for name, default in DEFAULTS.items():
        if getattr(args, name) is None:
            setattr(args, name, default)
    args.backlog = args.rate if args.backlog is None else args.backlog
    config = {k: vars(args)[k] for k in DEFAULTS}
    config.update(sqlite_tail=True, passive_checkpoint=False)
    fixed.validate(config)
    args.project, args.sqlite_tail, args.limits = source, True, {}
    report = dict(schema=1, settings=config, flags=fixed.FLAGS, columns=list(fixed.Row._fields),
                  verified=False, database_location=database_location(args.database_dir),
                  checkpoint_required=False, runner_sha256=digest(Path(fixed.__file__)),
                  drivers_sha256=fixed.dependencies(), platform=platform.platform(), python=platform.python_version())
    with database_workspace(args.database_dir, work) as database:
        fixed.measure(args, work, report, database)
    report["verified"] = report["complete"]
    fixed.verify(report, source, args.compiler, database_dir=args.database_dir)
    epoch = report["epoch_ns"]
    raw = struct.iter_unpack("=4q", (work / "commits.bin").read_bytes())
    commits = [Commit(i, first, n, a - epoch, b - epoch) for i, (first, n, a, b) in enumerate(raw, 1)]
    samples = storage.decode((work / "storage-probe.bin").read_bytes(), epoch)
    return evidence(report, commits, samples, provenance)


def verify(args, source, provenance):
    raw = args.verify.read_bytes()
    data = json.loads(raw)
    report = data["arrival"]
    fixed.verify(report, source, args.compiler, database_dir=args.database_dir)
    # Check independent clock, identity and JSON type invariants too. A
    # rehashed boolean cannot stand in for an integer schema or counter.
    tail.validate(report)
    for key in DEFAULTS:
        expected = getattr(args, key)
        require(expected is None or expected == report["settings"][key], "sync", f"Different --{key}")
    commits = list(map(Commit._make, data["commits"]))
    samples = list(map(storage.Sample._make, data["storage"]["samples"]))
    require(raw == serialize(evidence(report, commits, samples, provenance)),
            "sync", "Changed source, trace, summary or noncanonical capture")
    return data


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--output", type=Path)
    mode.add_argument("--verify", type=Path)
    parser.add_argument("--project", type=Path, default=ROOT / "examples/StoreApi")
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--database-dir", type=Path)
    for name in DEFAULTS:
        parser.add_argument("--" + name, type=int)
    args = parser.parse_args(argv)
    if args.output:
        if sys.platform == "win32" and sys.version_info < (3, 11):
            parser.error("Use Python 3.11+ on Windows")
        if args.output.exists() or (args.database_dir and not args.database_dir.is_dir()):
            parser.error("Use a new output file and an existing database parent")
    try:
        args.compiler = args.compiler.resolve(strict=True)
        with TemporaryDirectory(prefix="StoreApi sync counts ") as tmp:
            work = Path(tmp).resolve()
            source, provenance = prepare(work, args.project)
            if args.verify:
                data = verify(args, source, provenance)
            else:
                args.output.parent.mkdir(parents=True, exist_ok=True)
                data = run(args, work, source, provenance)
                with args.output.open("xb") as out:
                    out.write(serialize(data))
        print(json.dumps(data["summary"], allow_nan=False))
    except (Failure, OSError, KeyError, TypeError, ValueError, IndexError, AttributeError, struct.error) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
