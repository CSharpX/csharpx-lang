"""Exercise the isolated interval experiment with a real writer on disk."""

import argparse
from pathlib import Path
import sqlite3
import subprocess
from tempfile import TemporaryDirectory

import stage


def check(compiler, page_size):
    with TemporaryDirectory(prefix="CSharpX checkpoint ") as tmp:
        directory = Path(tmp)
        db = sqlite3.connect(directory / "writer.db")
        try:
            db.execute(f"PRAGMA page_size={page_size}")
            db.execute("CREATE TABLE fixture(id INTEGER)")
            assert db.execute("PRAGMA page_size").fetchone()[0] == page_size
        finally:
            db.close()
        project = stage.stage(directory / "trial")
        program = stage.ROOT / "tests/native/store_writer.csxx"
        (project / "Program.csxx").write_bytes(program.read_bytes())
        notes = project / "Notes.csxx"
        source = notes.read_text(encoding="utf-8")
        original = (stage.ROOT / "examples/StoreApi/Notes.csxx").read_text(encoding="utf-8")
        if source.count(stage.NEW) != 1 or source.replace(stage.NEW, stage.OLD) != original:
            raise ValueError("Staging changed other writer code")
        # Assert per-handle state in the fixture only, including rollback/reopen.
        expected = "4096" if page_size == 4096 else "1000"
        begin = 'db.Execute("BEGIN IMMEDIATE");'
        probe = f'''if (db.ExecuteScalar("PRAGMA wal_autocheckpoint") != "{expected}")
                        throw new InvalidOperationException("Wrong automatic checkpoint interval.");
                    string level = db.ExecuteScalar("PRAGMA main.synchronous");
                    if (level != "2" && level != "3")
                        throw new InvalidOperationException("Unsafe writer.");
                    {begin}'''
        if source.count(begin) != 1:
            raise ValueError("Writer transaction changed")
        notes.write_bytes(source.replace(begin, probe).encode())
        subprocess.run([compiler.resolve(), "run", project, "--release"], cwd=tmp, check=True, timeout=120)
        db = sqlite3.connect(directory / "writer.db")
        try:
            if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
                raise ValueError("Failed recovery after writer test")
        finally:
            db.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    compiler = parser.parse_args().compiler
    for size in (4096, 8192):
        check(compiler, size)
