"""Exercise the packaged StoreApi with persistent sockets, concurrent writers and real restarts."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
import socket
import sqlite3
import subprocess
from tempfile import TemporaryDirectory
from threading import Barrier
from time import monotonic, sleep


@contextmanager
def serve(exe, database, budget, slots, workers, stress=True, profile=None):
    env = dict(os.environ, CSXX_WORKERS=str(workers), CSXX_GC_STRESS=str(int(stress)), CSXX_GC_STATS="0")
    if profile is not None:
        env.update(CSXX_GC_PROFILE=str(profile.resolve()), CSXX_GC_PROFILE_MODE="summary")
    with TemporaryDirectory(prefix="CSharpX store ") as temp:
        out, err = Path(temp, "out"), Path(temp, "err")
        with out.open("wb") as stdout, err.open("wb") as stderr:
            server = subprocess.Popen(
                [exe, database, "0", str(budget), str(slots)], cwd=temp, env=env,
                stdout=stdout, stderr=stderr,
            )
            try:
                deadline = monotonic() + 20
                while not (banner := out.read_bytes()).endswith(b"\n"):
                    if server.poll() is not None or monotonic() >= deadline:
                        raise RuntimeError("No listening port")
                    sleep(0.01)
                match = re.fullmatch(rb"Listening on http://127\.0\.0\.1:(\d+)\r?\n", banner)
                if not match:
                    raise RuntimeError(f"Unexpected startup message {banner!r}")
                yield int(match[1])
                if budget:
                    if server.wait(timeout=20) or err.read_bytes():
                        raise RuntimeError("Request budget did not drain cleanly")
                else:
                    # Kill our isolated test process after an acknowledged
                    # commit, without letting it close its WAL connection.
                    if server.poll() is not None or err.read_bytes():
                        raise RuntimeError("Server exited before crash simulation")
                    server.kill()
                    server.wait(timeout=10)
            except Exception as error:
                raise RuntimeError(f"{Path(exe).stem} exit={server.poll()}, slots={slots}, workers={workers}, "
                                   f"stderr={err.read_bytes()!r}") from error
            finally:
                if server.poll() is None:
                    server.kill()
                    server.wait(timeout=10)


def check(actual, expected):
    if actual != expected:
        raise RuntimeError(f"Expected {expected!r}, got {actual!r}")


def client(port):
    return HTTPConnection("127.0.0.1", port, timeout=20)


def request(conn, verb, path, value=None, status=200, allow=None):
    body = json.dumps(value, ensure_ascii=False).encode("utf-8") if isinstance(value, dict) else value
    conn.request(verb, path, body, {"Content-Type": "application/json"})
    response = conn.getresponse()
    payload = response.read()
    check(response.getheader("Allow"), allow)
    check(response.getheader("Content-Type"), "application/json")
    if isinstance(status, tuple):
        if response.status not in status:
            raise RuntimeError(f"Unexpected {response.status} for {verb} {path}: {payload!r}")
    else:
        check(response.status, status)
    if response.status == 204:
        check(payload, b"")
        return None
    result = json.loads(payload)
    if response.status >= 400 and not isinstance(result.get("error"), str):
        raise RuntimeError(f"Expected JSON error: {result!r}")
    return result


def check_reuse(exe, database):
    # Every request uses a single live TCP connection, even though the
    # server has just one slot and runs on a single compute worker.
    original = "a 'quoted' note, \u2605 \U0001f680\n\x00 end"
    updated = "updated"
    with serve(exe, database, 0, 1, 1) as port, closing(client(port)) as conn:
        # A rejected length must fail before 100 Continue and release the
        # sole listener slot without consuming the application's budget.
        with socket.create_connection(("127.0.0.1", port), timeout=10) as oversized:
            oversized.sendall(b"POST /notes HTTP/1.1\r\nHost: localhost\r\n"
                              b"Content-Length: 65537\r\nExpect: 100-continue\r\n\r\n")
            try:
                check(oversized.recv(1), b"")
            except (ConnectionAbortedError, ConnectionResetError):
                pass
        check(request(conn, "GET", "/health"), {"ok": True})
        first = conn.sock
        if first is None:
            raise RuntimeError("Expected Keep-Alive")
        one = dict(id=1, text=original, revision=1)
        check(request(conn, "POST", "/notes", {"text": original}, 201), one)
        check(request(conn, "GET", "/notes/1"), one)
        request(conn, "GET", "/notes/01", status=404)
        request(conn, "GET", "/unknown", status=404)
        request(conn, "GET", "/notes", status=405, allow="POST")
        request(conn, "POST", "/notes/1", {}, 405, allow="GET, PUT, DELETE")
        request(conn, "DELETE", "/notes/1?revision=1&revision=1", status=400)
        request(conn, "DELETE", "/notes/1", status=400)
        request(conn, "PUT", "/notes/1", {"text": "lost", "revision": 2}, 409)
        for bad in (b"null", b"{", b'{"text":"ok","text":"again"}', {"text": True},
                    {"text": " "}, {"text": None}, {"text": "a" * 2049}):
            request(conn, "POST", "/notes", bad, 400)
        request(conn, "POST", "/notes", b" " * 16385, 413)
        request(conn, "POST", "/notes", b" " * 65536, 413)
        request(conn, "PUT", "/notes/1", {"text": "oops", "revision": -1}, 400)
        check(request(conn, "GET", "/notes/1"), one)
        check(request(conn, "PUT", "/notes/1", {"text": updated, "revision": 1}),
              dict(id=1, text=updated, revision=2))
        if conn.sock is not first:
            raise RuntimeError("Requests did not reuse the first socket")
    # Reopening the database must recover the acknowledged change.
    with serve(exe, database, 4, 4, 1) as port, closing(client(port)) as conn:
        check(request(conn, "GET", "/notes/1"), dict(id=1, text=updated, revision=2))
        request(conn, "DELETE", "/notes/1?revision=1", status=409)
        request(conn, "DELETE", "/notes/1?revision=2", status=204)
        request(conn, "GET", "/notes/1", status=404)
        if conn.sock is not None:
            raise RuntimeError("Final budgeted response must close the connection")


def check_contention(exe, database):
    # A different connection holds SQLite's writer lock. Reads should see
    # the committed state. A failed mutation must leave the revision intact.
    with serve(exe, database, 8, 8, 4) as port, closing(client(port)) as conn:
        row = request(conn, "POST", "/notes", {"text": "original"}, 201)
        check(row, dict(id=1, text="original", revision=1))
        with closing(sqlite3.connect(database)) as other:
            other.execute("BEGIN IMMEDIATE")
            other.execute("UPDATE notes SET text = 'uncommitted' WHERE id = 1")
            check(request(conn, "GET", "/notes/1"), row)
            check(request(conn, "PUT", "/notes/1", {"text": "lost", "revision": 1}, 503),
                  {"error": "database unavailable"})
            other.rollback()
        check(request(conn, "GET", "/notes/1"), row)
        check(request(conn, "PUT", "/notes/1", {"text": "recovered", "revision": 1}),
              dict(id=1, text="recovered", revision=2))
        # Both autocommit and explicit transaction failures must release
        # the writer permit. A subsequent delete must still take effect.
        with closing(sqlite3.connect(database, isolation_level=None)) as other:
            for action in ("INSERT", "DELETE"):
                other.execute(f"CREATE TRIGGER abort_{action} BEFORE {action} ON notes "
                              "BEGIN SELECT RAISE(ABORT, 'injected failure'); END")
            request(conn, "POST", "/notes", {"text": "uncommitted"}, 503)
            request(conn, "DELETE", "/notes/1?revision=2", status=503)
            other.execute("DROP TRIGGER abort_DELETE")
        request(conn, "DELETE", "/notes/1?revision=2", status=204)
    with closing(sqlite3.connect(database)) as db:
        check(db.execute("SELECT COUNT(*) FROM notes").fetchone(), (0,))


def check_concurrency(exe, database):
    size = 32

    def publish(index):
        text = f"note '{index}'"
        with closing(client(port)) as conn:
            row = request(conn, "POST", "/notes", {"text": text}, 201)
            check(row, dict(id=row["id"], text=text, revision=1))
            check(request(conn, "GET", f"/notes/{row['id']}"), row)
            return row

    def compete(index):
        with closing(client(port)) as conn:
            text = f"candidate {index}"
            row = request(conn, "PUT", "/notes/2", {"text": text, "revision": 1}, (200, 409))
            if "error" in row:
                check(row, {"error": "stale revision"})
                return None
            check(row, dict(id=2, text=text, revision=2))
            return row

    with serve(exe, database, 3 * size + 2, 32, 4) as port, ThreadPoolExecutor(16) as pool:
        check_rows = {row["id"]: row for row in pool.map(publish, range(size))}
        check(sorted(check_rows), list(range(2, size + 2)))
        winners = [row for row in pool.map(compete, range(size)) if row is not None]
        check(len(winners), 1)
        check_rows[2] = winners[0]
        with closing(client(port)) as conn:
            check(request(conn, "GET", "/notes/2"), winners[0])
            check(request(conn, "GET", "/health"), {"ok": True})

    with serve(exe, database, size + 1, 8, 4) as port, closing(client(port)) as conn:
        request(conn, "GET", "/notes/1", status=404)
        for number, expected in check_rows.items():
            check(request(conn, "GET", f"/notes/{number}"), expected)
    with closing(sqlite3.connect(database)) as db:
        check(db.execute("PRAGMA quick_check").fetchall(), [("ok",)])
        check(db.execute("SELECT COUNT(*), SUM(revision) FROM notes").fetchone(), (size, size + 1))


def check_ignored_writes(exe, database):
    # A trigger can suppress a mutation without raising a SQLite error. A
    # reused connection still holds the ID of the last successful insert.
    with serve(exe, database, 8, 4, 1) as port, closing(client(port)) as conn:
        original = dict(id=1, text="original", revision=1)
        check(request(conn, "POST", "/notes", {"text": "original"}, 201), original)
        with closing(sqlite3.connect(database, isolation_level=None)) as other:
            for action in ("INSERT", "UPDATE", "DELETE"):
                other.execute(f"CREATE TRIGGER skip_{action} BEFORE {action} ON notes "
                              "BEGIN SELECT RAISE(IGNORE); END")
            request(conn, "POST", "/notes", {"text": "ignored"}, 503)
            request(conn, "PUT", "/notes/1", {"text": "ignored", "revision": 1}, 503)
            request(conn, "DELETE", "/notes/1?revision=1", status=503)
            check(request(conn, "GET", "/notes/1"), original)
            for action in ("INSERT", "UPDATE", "DELETE"):
                other.execute(f"DROP TRIGGER skip_{action}")
        new = request(conn, "POST", "/notes", {"text": "second"}, 201)
        check(new["id"] > 1, True)
        check(request(conn, "GET", f"/notes/{new['id']}"), new)
        request(conn, "DELETE", "/notes/1?revision=1", status=204)
    with closing(sqlite3.connect(database)) as db:
        check(db.execute("SELECT id, text, revision FROM notes").fetchall(), [(new["id"], "second", 1)])


def check_writer_replies(exe, database):
    # On one worker every blocked channel operation must yield. Mix successful
    # inserts with forced rollbacks so a stale reply cannot look like a
    # successful result for the next caller. Disk reads verify the assigned IDs.
    size = 16
    rejected = set(range(0, size, 4))
    gate = Barrier(size, timeout=20)

    def create(number):
        text = f"line {number}\n\u2605|\x00" if number not in rejected else "reject"
        with closing(client(port)) as conn:
            gate.wait()
            if number in rejected:
                request(conn, "POST", "/notes", {"text": text}, 503)
                return None
            row = request(conn, "POST", "/notes", {"text": text}, 201)
            check(row, dict(id=row["id"], text=text, revision=1))
            check(request(conn, "GET", f"/notes/{row['id']}"), row)
            return row["id"], text

    with serve(exe, database, 2 * size - len(rejected), size, 1) as port:
        with closing(sqlite3.connect(database, isolation_level=None)) as db:
            db.execute("CREATE TRIGGER refuse BEFORE INSERT ON notes WHEN NEW.text = 'reject' "
                       "BEGIN SELECT RAISE(ABORT, 'injected failure'); END")
        with ThreadPoolExecutor(size) as pool:
            assigned = sorted(row for row in pool.map(create, range(size)) if row)
    check([k for k, _ in assigned], list(range(1, size - len(rejected) + 1)))
    with closing(sqlite3.connect(database)) as db:
        check(db.execute("SELECT id, text FROM notes ORDER BY id").fetchall(), assigned)
        check(db.execute("PRAGMA integrity_check").fetchall(), [("ok",)])


def check_reader_replies(exe, database):
    # A private reader serves many callers. An undecodable field closes
    # its connection. The next lookup must see its own committed version.
    size = 16
    gate = Barrier(size, timeout=20)
    keys = range(1, size + 1)

    def fetch(key):
        with closing(client(port)) as conn:
            gate.wait()
            path = f"/notes/{key}"
            if revision == 1 and key % 4 == 0:
                check(request(conn, "GET", path, status=503), {"error": "database unavailable"})
            else:
                check(request(conn, "GET", path), dict(id=key, text=f"note {key}", revision=revision))

    with serve(exe, database, 2 * size, size, 4) as port, ThreadPoolExecutor(size) as pool:
        with closing(sqlite3.connect(database)) as db:
            db.executemany("INSERT INTO notes VALUES (?, ?, 1)", [(i, f"note {i}") for i in keys])
            db.execute("UPDATE notes SET text = CAST(X'FF' AS TEXT) WHERE id % 4 = 0")
            db.commit()
            revision = 1
            list(pool.map(fetch, keys))
            db.execute("UPDATE notes SET text = 'note ' || id, revision = 2")
            db.commit()
            revision = 2
            list(pool.map(fetch, keys))


def verify_native_client(exe, program):
    # Exact budgets ensure each native server drains without SIGTERM. Read
    # the same record from a fresh process before deleting its last revision.
    with TemporaryDirectory(prefix="CSharpX native client ") as temp:
        database = Path(temp, "client.db")
        env = dict(os.environ, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1",
                   CSXX_WORKERS="1", CSXX_GC_STRESS="1", CSXX_GC_STATS="0")

        def run(port, *args):
            return subprocess.check_output([program, str(port), *args], text=True, cwd=temp,
                                           env=env, timeout=40).splitlines()

        with serve(exe, database, 10, 16, 4) as port:
            message, note = run(port)
            check(message, "8 concurrent edits, 1 committed, 7 conflicts.")
            check(json.loads(note)["revision"], 2)
        with serve(exe, database, 3, 4, 1) as port:
            check(run(port, "1", "--delete"), [note, "Deleted note 1 at revision 2."])
        with closing(sqlite3.connect(database)) as db:
            check(db.execute("SELECT COUNT(*) FROM notes").fetchone(), (0,))
    print("Verified the native NotesClient across a StoreApi restart.")


def verify_store_api(executable):
    exe = Path(executable).resolve()
    with TemporaryDirectory(prefix="CSharpX database ") as temp:
        database = Path(temp, "notes \u2605.db")
        for args in [(), (":memory:",), (database, "0", "0", "1025")]:
            result = subprocess.run([exe, *args], cwd=temp, capture_output=True, timeout=10)
            check(result.returncode, 2)
        check_reuse(exe, database)
        check_ignored_writes(exe, Path(temp, "ignored.db"))
        check_writer_replies(exe, Path(temp, "replies.db"))
        check_reader_replies(exe, Path(temp, "reader.db"))
        check_concurrency(exe, database)
        check_contention(exe, Path(temp, "contention.db"))
    print("Verified StoreApi Keep-Alive, routing, optimistic writes, lock recovery, WAL recovery and persistence.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    verify_store_api(parser.parse_args().executable)
