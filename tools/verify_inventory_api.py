"""Check native stock reservations, duplicate delivery, rollback and restart."""

import argparse
from collections import Counter
from contextlib import ExitStack, closing, contextmanager
from http.client import HTTPResponse
import json
import os
from pathlib import Path
from select import select
import socket
import sqlite3
import subprocess
from tempfile import TemporaryDirectory

from verify_store_api import check, client, request, serve


def record(key, quantity, state="reserved"):
    return dict(id=key, quantity=quantity, state=state)


@contextmanager
def pending(port, operations):
    """Gate PUT on admission and DELETE on the final header delimiter."""
    body = b'{"quantity":4}'
    with ExitStack() as stack:
        peers = []
        for method, key in operations:
            peer = stack.enter_context(socket.create_connection(("127.0.0.1", port), timeout=20))
            header = (f"{method} /reservations/{key} HTTP/1.1\r\nHost: localhost\r\n"
                      "Connection: close\r\n")
            if method == "PUT":
                header += (f"Content-Length: {len(body)}\r\nContent-Type: application/json\r\n"
                           "Expect: 100-continue\r\n\r\n")
            peer.sendall(header.encode("ascii"))
            peers.append(peer)
        for (method, _), peer in zip(operations, peers):
            if method == "PUT":
                with peer.makefile("rb") as stream:
                    check(stream.read(25), b"HTTP/1.1 100 Continue\r\n\r\n")
        for (method, _), peer in zip(operations, peers):
            peer.sendall(body if method == "PUT" else b"\r\n")
        yield peers


def reply(peer):
    with HTTPResponse(peer) as response:
        response.begin()
        check(response.getheader("Content-Type"), "application/json")
        data = response.read()
        if response.status == 204:
            check(data, b"")
            return 204, None
        return response.status, json.loads(data)


def burst(port, method, keys):
    with pending(port, [(method, key) for key in keys]) as peers:
        statuses = []
        for key, peer in zip(keys, peers):
            status, data = reply(peer)
            statuses.append(status)
            if method == "DELETE":
                check(status, 204)
            elif status == 409:
                check(data, {"error": "insufficient stock"})
            else:
                check(data, record(key, 4))
        return statuses


def audit(database, expected, rows=None):
    with closing(sqlite3.connect(database)) as db:
        check(db.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
        check(db.execute("SELECT available FROM stock").fetchall(), [(expected,)])
        reserved, = db.execute("SELECT coalesce(sum(quantity), 0) FROM reservations WHERE cancelled = 0").fetchone()
        check(expected + reserved, 64)
        if rows is not None:
            check(db.execute("SELECT id, quantity, cancelled FROM reservations ORDER BY id").fetchall(), rows)


def first_ready(peers):
    ready, _, _ = select(peers, [], [], 20)
    if not ready:
        raise RuntimeError("No reservation response before the client deadline")
    return ready[0]


def check_ignored_writes(exe, database, stress):
    # SQLite reports success with zero changed rows for RAISE(IGNORE).
    # Skip each half of both transactions, then retry the same key.
    with serve(exe, database, 6, 2, 1, stress) as port, closing(client(port)) as c, \
            closing(sqlite3.connect(database, isolation_level=None)) as writer:
        path = "/reservations/7"
        for verb, events, stock, rows in [
            ("PUT", ("UPDATE ON stock", "INSERT ON reservations"), 64, []),
            ("DELETE", ("UPDATE ON reservations", "UPDATE ON stock"), 60, [(7, 4, 0)]),
        ]:
            for event in events:
                writer.execute(f"CREATE TRIGGER skip BEFORE {event} BEGIN SELECT RAISE(IGNORE); END")
                body = {"quantity": 4} if verb == "PUT" else None
                check(request(c, verb, path, body, 503), {"error": "database unavailable"})
                writer.execute("DROP TRIGGER skip")
                audit(database, stock, rows)
            if verb == "PUT":
                check(request(c, verb, path, {"quantity": 4}, 201), record(7, 4))
            else:
                request(c, verb, path, status=204)
    audit(database, 64, [(7, 4, 1)])


def check_recovery(exe, database, stress):
    # Leave one of nine slots for reads. Only two workers are available.
    unavailable = {"error": "database unavailable"}
    with serve(exe, database, 0, 9, 2, stress) as port:
        with closing(sqlite3.connect(database, isolation_level=None)) as writer, closing(client(port)) as c:
            writer.execute("BEGIN IMMEDIATE")
            writer.execute("UPDATE stock SET available = 1")
            with pending(port, [("PUT", 1)] * 8) as peers:
                # Wait for a real lock timeout, without assuming which client
                # acquired the writer permit or when the scheduler ran it.
                first = first_ready(peers)
                check(reply(first), (503, unavailable))
                check(request(c, "GET", "/stock"), {"available": 64})
                check(request(c, "GET", "/health"), {"ok": True})
                writer.rollback()

                # A slow host may time out more than one writer. A waiting
                # request must still commit and another must replay it.
                statuses = Counter()
                for peer in peers:
                    if peer is first:
                        continue
                    status, value = reply(peer)
                    check(value, unavailable if status == 503 else record(1, 4))
                    statuses[status] += 1
                check(statuses[201], 1)
                if not statuses[200] or set(statuses) - {200, 201, 503}:
                    raise RuntimeError(f"Queued writes failed to recover: {statuses}")
        audit(database, 60, [(1, 4, 0)])

        # Discard the reply after observing the commit independently. The
        # zero request budget makes serve kill the process with its WAL open.
        with pending(port, [("PUT", 2)]) as peers:
            first_ready(peers)
            audit(database, 56, [(1, 4, 0), (2, 4, 0)])

    # Reopen through the native service first. A replay concurrent with a
    # cancellation can see either state but can never recreate the record.
    operations = [("PUT", 2), ("DELETE", 2)] * 8
    with serve(exe, database, len(operations) + 4, len(operations), 4, stress) as port:
        with closing(client(port)) as c:
            check(request(c, "PUT", "/reservations/2", {"quantity": 4}), record(2, 4))
            check(request(c, "GET", "/stock"), {"available": 56})
        cancelled = record(2, 4, "cancelled")
        with pending(port, operations) as peers:
            for (method, _), peer in zip(operations, peers):
                result = reply(peer)
                if method == "DELETE":
                    check(result, (204, None))
                elif result != (200, record(2, 4)):
                    check(result, (200, cancelled))
        with closing(client(port)) as c:
            check(request(c, "PUT", "/reservations/2", {"quantity": 4}), cancelled)
            check(request(c, "GET", "/stock"), {"available": 60})
    audit(database, 60, [(1, 4, 0), (2, 4, 1)])


def verify_inventory_api(executable, clients=32, stress=True):
    exe = Path(executable).resolve()
    with TemporaryDirectory(prefix="CSharpX inventory ") as folder:
        database = Path(folder, "inventory.db")
        for args in [(), (":memory:",), (database, "0", "0", "129")]:
            result = subprocess.run([exe, *args], cwd=folder, capture_output=True, timeout=10)
            check(result.returncode, 2)

        # A zero budget makes serve kill the process with the WAL still open.
        with serve(exe, database, 0, clients, 4, stress) as port:
            with closing(client(port)) as c:
                check(request(c, "GET", "/health"), {"ok": True})
                check(request(c, "GET", "/stock"), {"available": 64})
                for invalid in ("0", "-1", "01", "9223372036854775808"):
                    request(c, "PUT", f"/reservations/{invalid}", {"quantity": 1}, 404)
                for body in (b"{", b'{"quantity":1,"quantity":2}', {}, {"other": 1},
                             {"quantity": 1, "price": 0}, {"quantity": 0}, {"quantity": 65},
                             {"quantity": 1.5}, {"quantity": "1"}, {"quantity": None}):
                    request(c, "PUT", "/reservations/1", body, 400)
                request(c, "DELETE", "/reservations/1", status=404)
                # Fail the second write, after the debit. No partial effect may survive.
                with closing(sqlite3.connect(database, isolation_level=None)) as db:
                    db.execute("CREATE TRIGGER fail BEFORE INSERT ON reservations "
                               "BEGIN SELECT RAISE(ABORT, 'injected failure'); END")
                    check(request(c, "PUT", "/reservations/1", {"quantity": 4}, 503),
                          {"error": "database unavailable"})
                    db.execute("DROP TRIGGER fail")
                check(request(c, "GET", "/stock"), {"available": 64})
                request(c, "GET", "/reservations/1", status=404)
            check(Counter(burst(port, "PUT", [1] * clients)), {201: 1, 200: clients - 1})
            keys = list(range(2, clients + 2))
            outcomes = burst(port, "PUT", keys)
            check(Counter(outcomes), {201: 15, 409: clients - 15})
            with closing(client(port)) as c:
                check(request(c, "GET", "/stock"), {"available": 0})
                request(c, "PUT", "/reservations/1", {"quantity": 5}, 409)
        audit(database, 0)

        with serve(exe, database, 2 * clients + 4, clients, 4, stress) as port:
            with closing(client(port)) as c:
                check(request(c, "PUT", "/reservations/1", {"quantity": 4}), record(1, 4))
                for key, status in zip(keys, outcomes):
                    if status == 201:
                        check(request(c, "GET", f"/reservations/{key}"), record(key, 4))
                    else:
                        request(c, "GET", f"/reservations/{key}", status=404)
            burst(port, "DELETE", [1] * clients)
            with closing(client(port)) as c:
                cancelled = record(1, 4, "cancelled")
                check(request(c, "GET", "/reservations/1"), cancelled)
                check(request(c, "PUT", "/reservations/1", {"quantity": 4}), cancelled)
                check(request(c, "GET", "/stock"), {"available": 4})
        audit(database, 4)
        with serve(exe, database, 3, 1, 1, stress) as port, closing(client(port)) as c:
            check(request(c, "PUT", "/reservations/1", {"quantity": 4}), cancelled)
            request(c, "DELETE", "/reservations/1", status=204)
            check(request(c, "GET", "/stock"), {"available": 4})
        audit(database, 4)
        check_ignored_writes(exe, Path(folder, "ignored.db"), stress)
        check_recovery(exe, Path(folder, "contention.db"), stress)
    print(f"Verified InventoryApi with {clients} simultaneous uploads, GC stress={stress}, "
          "rollback, duplicate delivery, oversell protection, writer timeouts, lost replies and WAL recovery.")


def verify_inventory_client(executable, program):
    env = dict(os.environ, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1",
               CSXX_GC_STRESS="1", CSXX_WORKERS="1")
    with TemporaryDirectory(prefix="CSharpX inventory client ") as folder:
        database = Path(folder, "client.db")

        def run(port, *args):
            return subprocess.check_output([program, str(port), *args], text=True, cwd=folder,
                                           env=env, timeout=30).strip()

        with serve(executable, database, 3, 4, 1) as port:
            check(json.loads(run(port, "7", "3")), record(7, 3))
            check(json.loads(run(port, "7", "3")), record(7, 3))
            check(json.loads(run(port)), {"available": 61})
        with serve(executable, database, 4, 4, 1) as port:
            check(json.loads(run(port, "7")), record(7, 3))
            check(run(port, "7", "--cancel"), "Cancelled reservation 7.")
            check(json.loads(run(port, "7", "3")), record(7, 3, "cancelled"))
            check(json.loads(run(port)), {"available": 64})
        audit(database, 64)
    print("Verified native InventoryClient across an InventoryApi restart.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--clients", type=int, default=32)
    parser.add_argument("--normal", action="store_true", help="Use the normal GC schedule")
    args = parser.parse_args()
    if not 16 <= args.clients <= 128:
        parser.error("--clients must be between 16 and 128")
    verify_inventory_api(args.executable, args.clients, not args.normal)
