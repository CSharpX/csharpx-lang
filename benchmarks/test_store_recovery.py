"""Close a client before a write can commit, then check reply ownership and recovery."""

import argparse
import json
from contextlib import closing
from pathlib import Path
import sqlite3
from tempfile import TemporaryDirectory
from time import monotonic, sleep
from types import SimpleNamespace

import store_arrivals as fixed
from verify_store_api import check, client, request, serve


def exercise(exe, db, workers, stress):
    first = "unobserved '★'"
    texts = ["x", "a" * 1900, "next '日本語'\n★", "z"]
    expected = [(1, first, 1)]
    with serve(exe, db, 2 + len(texts), 8, workers, stress) as port:
        # The independent writer lock makes it impossible to commit until
        # after the HTTP client has closed. Never retry an ambiguous write.
        with closing(sqlite3.connect(db, isolation_level=None)) as other:
            other.execute("BEGIN IMMEDIATE")
            other.execute("CREATE TRIGGER reject_insert BEFORE INSERT ON notes WHEN NEW.text = 'reject' "
                          "BEGIN SELECT RAISE(FAIL, 'injected failure'); END")
            with closing(client(port)) as gone:
                gone.request("POST", "/notes", json.dumps(dict(text=first)).encode(),
                             {"Content-Type": "application/json"})
            other.commit()
            deadline = monotonic() + 10
            while not other.execute("SELECT COUNT(*) FROM notes").fetchone()[0]:
                if monotonic() >= deadline:
                    raise RuntimeError("The interrupted client's write never committed")
                sleep(0.01)
            check(other.execute("SELECT id,text,revision FROM notes").fetchall(), expected)

        with closing(client(port)) as live:
            for i, text in enumerate(texts, 2):
                if i == 4:
                    request(live, "POST", "/notes", {"text": "reject"}, 503)
                check(request(live, "POST", "/notes", {"text": text}, 201),
                      dict(id=i, text=text, revision=1))
                expected.append((i, text, 1))

    with serve(exe, db, len(expected), 8, workers, stress) as port, closing(client(port)) as reader:
        for key, text, revision in expected:
            check(request(reader, "GET", f"/notes/{key}"), dict(id=key, text=text, revision=revision))
    with closing(sqlite3.connect(db)) as disk:
        check(disk.execute("SELECT id,text,revision FROM notes ORDER BY id").fetchall(), expected)
        check(disk.execute("SELECT seq FROM sqlite_sequence WHERE name='notes'").fetchall(), [(len(expected),)])
        check(disk.execute("PRAGMA integrity_check").fetchall(), [("ok",)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--database-dir", type=Path)
    args = parser.parse_args()
    build = SimpleNamespace(compiler=args.compiler.resolve(strict=True), project=fixed.ROOT / "examples/StoreApi")
    with TemporaryDirectory(prefix="CSharpX recovery ") as temp:
        work = Path(temp).resolve()
        exe = fixed.build_application(build, work, {})
        with fixed.backend.database_workspace(args.database_dir, work) as data:
            for n in (1, 4):
                for stress in (False, True):
                    exercise(exe, data / f"disconnect-{n}-{stress}.db", n, stress)
    print("Verified interrupted writes, subsequent replies, IDs, revisions and restart in both GC modes.")
