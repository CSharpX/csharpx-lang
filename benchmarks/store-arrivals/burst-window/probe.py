"""Count original and burst timer attempts alongside the existing StoreApi VFS probe."""

import argparse
import json
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import store_sync_counts as sync
from store_sync_counts import digest, replace, require, serialize


# The writer is the only producer. Record only attempted delays and write
# their trace after shutdown. No file calls occur on the admission path.
RECORDER = """
static int64_t wait_count, waits[MAX_WRITES][4];
void ObserveWait(int32_t mode, int64_t start) {
    if (wait_count < MAX_WRITES) {
        int64_t *row = waits[wait_count];
        row[0] = batch_count + 1;
        row[1] = mode;
        row[2] = start;
        row[3] = csxx_timestamp();
    }
    ++wait_count;
}
static int WriteWaits(void) {
    if (wait_count > MAX_WRITES) return 1;
    FILE *f = open_probe_output("admissions.bin");
    if (!f) return 1;
    size_t n = (size_t)wait_count;
    int ok = fwrite(waits, sizeof waits[0], n, f) == n;
    return fclose(f) != 0 || !ok;
}
"""


def prepare(work, project):
    source, provenance = sync.prepare(work, project)
    helper = work / "StoreApi/sync_counts.c"
    begin = "int32_t SyncFinish(void) {"
    helper.write_bytes(replace(helper.read_text(encoding="utf-8"), begin,
                               RECORDER + begin + "\n    if (WriteWaits()) return 1;").encode())
    api = source / "SyncProbe.csxx"
    declaration = """    [DllImport("__Internal")]
    public static extern void ObserveWait(int mode, long start);"""
    api.write_bytes(replace(api.read_text(encoding="utf-8"), "\n}", "\n" + declaration + "\n}").encode())
    writer = source / "Notes.csxx"
    code = writer.read_text(encoding="utf-8")
    for ms, elapsed in ((1, "elapsed"), (2, "Stopwatch.GetTimestamp() - now")):
        marker = f"window.Waited({elapsed}, accepted);"
        code = replace(code, marker, f"{marker}\n                    SyncProbe.ObserveWait(accepted ? {ms} : -{ms}, now);")
    writer.write_bytes(code.encode())
    provenance.update(helper_sha256=digest(helper), admission_probe_sha256=digest(Path(__file__)))
    return source, provenance


def summarize(data, events, enabled):
    commits = data["commits"]
    rows = sorted(map(sync.fixed.Row._make, data["arrival"]["rows"]), key=lambda r: r.note_id)
    clients = data["summary"]["warmups"]
    last = clients
    burst = ordinary = rejected = 0
    for batch, mode, start, end in events:
        require(all(type(v) is int for v in (batch, mode, start, end)) and
                last < batch <= len(commits) and mode in (1, -1, 2, -2),
                "admission", "Invalid or duplicate timer observation")
        _, first, count, commit, _ = commits[batch - 1]
        require(commits[batch - 2][-1] <= start <= end <= commit and
                rows[first - clients - 1].issue_ns <= start,
                "admission", "Timer outside request or transaction order")
        if abs(mode) == 1:
            require(enabled and count >= 3, "admission", "Unexpected burst admission")
            burst += 1
        else:
            ordinary += 1
        rejected += mode < 0
        last = batch
    return dict(columns=["batch_id", "signed_request_ms", "start_ns", "end_ns"], events=events,
                ordinary_attempts=ordinary, burst_attempts=burst, rejected=rejected,
                trace_sha256=sync.sha256(serialize([data["capture_sha256"], events])).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--project", type=Path, required=True)
    parser.add_argument("--database-dir", type=Path)
    for name in sync.DEFAULTS:
        parser.add_argument("--" + name, type=int)
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path)
    action.add_argument("--verify", type=Path)
    args = parser.parse_args()
    args.compiler = args.compiler.resolve(strict=True)
    if args.output and (args.output.exists() or (args.database_dir and not args.database_dir.is_dir())):
        parser.error("Use a fresh output path and an existing database parent")
    with TemporaryDirectory(prefix="StoreApi admission ") as tmp:
        work = Path(tmp).resolve()
        source, provenance = prepare(work, args.project)
        entry = (source / "Program.csxx").read_text(encoding="utf-8")
        enabled = "bool burstWait = args.Length < 5 ||" in entry
        if args.verify:
            raw = json.loads(args.verify.read_bytes())["admission"]
            data = sync.verify(args, source, dict(provenance, admission=raw))
            result = summarize(data, raw["events"], enabled)
            require(serialize(raw) == serialize(result), "admission", "Changed timer observations")
        else:
            data = sync.run(args, work, source, provenance)
            epoch = data["arrival"]["epoch_ns"]
            waits = struct.iter_unpack("=4q", (work / "admissions.bin").read_bytes())
            events = [[b, m, s - epoch, e - epoch] for b, m, s, e in waits]
            result = data["admission"] = summarize(data, events, enabled)
            args.output.parent.mkdir(parents=True, exist_ok=True)
            with args.output.open("xb") as output:
                output.write(serialize(data))
        print(json.dumps({**data["summary"], **{k: result[k] for k in
                          ("ordinary_attempts", "burst_attempts", "rejected")}}))


if __name__ == "__main__":
    main()
