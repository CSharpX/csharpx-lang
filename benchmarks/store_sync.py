"""Optional SQLite VFS observations for the private StoreApi writer probe."""

from pathlib import Path
import struct
from typing import NamedTuple

from backend_soak import digest, require

HELPER = Path(__file__).with_name("store_sync_probe.c")
CAPACITY = 250_128  # One commit per arrival plus one warmup per client.
DECLARATIONS = """
    [DllImport("__Internal")]
    public static extern int StorageStart();
    [DllImport("__Internal")]
    public static extern void StorageBegin();
    [DllImport("__Internal")]
    public static extern void StorageEnd();
    [DllImport("__Internal")]
    public static extern int StorageFinish();
"""


def configure(project, helper, replace):
    def edit(name, old, new):
        target = project / name
        source = target.read_text(encoding="utf-8")
        target.write_bytes(replace(source, old, new).encode())

    edit("WriterProbe.csxx", "\n}", DECLARATIONS + "}")
    edit("Program.csxx", "using var anchor =", "if (WriterProbe.StorageStart() != 0) return 1;\n    using var anchor =")
    edit("Program.csxx", "return WriterProbe.WriterFinish",
         "if (WriterProbe.StorageFinish() != 0) return 1;\n    return WriterProbe.WriterFinish")
    edit("Notes.csxx", 'db.Execute("COMMIT");', """WriterProbe.StorageBegin();
                        try { db.Execute("COMMIT"); }
                        finally { WriterProbe.StorageEnd(); }""")
    code = replace(helper.read_text(encoding="utf-8"), "CAPACITY = 8192", f"CAPACITY = {CAPACITY}")
    helper.write_bytes((code + "\n" + HELPER.read_text(encoding="utf-8")).encode())


class Sample(NamedTuple):
    first_ns: int
    last_ns: int
    wal_sync_calls: int
    wal_sync_ns: int
    db_sync_calls: int
    db_sync_ns: int
    other_sync_calls: int
    other_sync_ns: int
    write_calls: int
    write_ns: int
    errors: int


def decode(raw, epoch):
    row = struct.Struct(f"={len(Sample._fields)}q")
    require(0 < len(raw) <= CAPACITY * row.size and len(raw) % row.size == 0,
            "storage", "Invalid storage trace length")
    return [Sample(first - epoch, last - epoch, *values) for first, last, *values in row.iter_unpack(raw)]


def validate(batches, samples):
    require(0 < len(samples) == len(batches) <= CAPACITY, "storage", "Expected one sample per commit")
    for b, s in zip(batches, samples):
        require(all(type(v) is int for v in s) and s.errors == 0 and min(s[2:]) >= 0
                and s.wal_sync_calls and s.write_calls
                and all(c or not ns for c, ns in zip(s[2:10:2], s[3:10:2]))
                and b.commit_ns <= s.first_ns <= s.last_ns <= b.committed_ns
                and sum(s[3:10:2]) <= s.last_ns - s.first_ns,
                "storage", f"Invalid, missing or failed VFS calls for batch {b.batch_id}")
    return dict(helper_sha256=digest(HELPER), decoder_sha256=digest(Path(__file__)),
                columns=list(Sample._fields), samples=samples)
