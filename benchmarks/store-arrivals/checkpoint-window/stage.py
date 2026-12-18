"""Stage an isolated StoreApi writer with a larger automatic checkpoint interval."""

import argparse
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
OLD = '''                    if (!db.IsOpen) OpenWorker(db);
                    db.Execute("BEGIN IMMEDIATE");'''
NEW = '''                    if (!db.IsOpen)
                    {
                        OpenWorker(db);
                        // Change only this writer's automatic checkpoint interval.
                        // Do not opt in on unexpected page sizes or platform defaults.
                        if (db.ExecuteScalar("PRAGMA page_size") == "4096" &&
                            db.ExecuteScalar("PRAGMA wal_autocheckpoint") == "1000")
                        {
                            if (db.ExecuteScalar("PRAGMA wal_autocheckpoint=4096") != "4096")
                                throw new SqliteException("Checkpoint interval was not applied.", 1);
                        }
                    }
                    db.Execute("BEGIN IMMEDIATE");'''


def tune(source):
    if source.count(OLD) != 1:
        raise ValueError("Expected one writer open immediately before BEGIN")
    return source.replace(OLD, NEW)


def stage(destination):
    dest = destination / "examples"
    notes = ROOT / "examples/StoreApi/Notes.csxx"
    updated = tune(notes.read_text(encoding="utf-8"))
    destination.mkdir(parents=True)
    for name in ("StoreApi", "CSharpX.Routing"):
        target = dest / name
        target.mkdir(parents=True)
        for p in (ROOT / "examples" / name).iterdir():
            if p.suffix in (".csxx", ".csxxproj"):
                (target / p.name).write_bytes(updated.encode() if p == notes else p.read_bytes())
    return dest / "StoreApi"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    print(stage(parser.parse_args().destination))
