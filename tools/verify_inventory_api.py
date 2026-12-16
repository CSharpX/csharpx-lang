"""Check native stock reservations, duplicate delivery, rollback and restart."""

import argparse
from collections import Counter
from contextlib import ExitStack, closing
from http.client import HTTPResponse
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
from tempfile import TemporaryDirectory

from verify_store_api import check, client, request, serve


def record(key, quantity, state="reserved"):
    return dict(id=key, quantity=quantity, state=state)


def burst(port, method, keys):
    """Gate PUT on admission and DELETE on the final header delimiter."""
    body = b'{"quantity":4}' if method == "PUT" else b"\r\n"
    with ExitStack() as stack:
        peers = []
        for key in keys:
            peer = stack.enter_context(socket.create_connection(("127.0.0.1", port), timeout=20))
            header = (f"{method} /reservations/{key} HTTP/1.1\r\nHost: localhost\r\n"
                      "Connection: close\r\n")
            if method == "PUT":
                header += (f"Content-Length: {len(body)}\r\nContent-Type: application/json\r\n"
                           "Expect: 100-continue\r\n\r\n")
            peer.sendall(header.encode("ascii"))
            peers.append(peer)
        if method == "PUT":
            for peer in peers:
                with peer.makefile("rb") as stream:
                    check(stream.read(25), b"HTTP/1.1 100 Continue\r\n\r\n")
        for peer in peers:
            peer.sendall(body)
        statuses = []
        for i, peer in enumerate(peers):
            with HTTPResponse(peer) as response:
                response.begin()
                data = response.read()
                statuses.append(response.status)
                if method == "DELETE":
                    check(response.status, 204)
                    check(data, b"")
                elif response.status == 409:
                    check(json.loads(data), {"error": "insufficient stock"})
                else:
                    check(json.loads(data), record(keys[i], 4))
        return statuses


def audit(database, expected):
    with closing(sqlite3.connect(database)) as db:
        check(db.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
        check(db.execute("SELECT available FROM stock").fetchall(), [(expected,)])
        reserved, = db.execute("SELECT coalesce(sum(quantity), 0) FROM reservations WHERE cancelled = 0").fetchone()
        check(expected + reserved, 64)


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
    print(f"Verified InventoryApi with {clients} simultaneous uploads, GC stress={stress}, "
          "rollback, duplicate delivery, oversell protection and WAL recovery.")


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
