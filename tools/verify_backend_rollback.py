"""Rehearse upgrade and rollback between two trusted, extracted SDKs on loopback."""
import argparse
from contextlib import closing
import hashlib
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
from tempfile import TemporaryDirectory

from verify_orders_api import Server, credentials, order
from verify_store_api import check, client, request, serve
from with_postgres import EXE, cluster


def build(sdk, work):
    compiler = sdk.resolve() / "bin" / ("csxx" + EXE)
    env = dict(os.environ, CSXX_CACHE_DIR=str(work / "cache"))
    version = subprocess.check_output([compiler, "--version"], text=True, env=env, timeout=15).strip()
    print(work.name, version, "compiler SHA-256", hashlib.sha256(compiler.read_bytes()).hexdigest(), flush=True)
    apps = {}
    for name in ("CSharpX.Routing", "StoreApi", "OrdersApi"):
        shutil.copytree(sdk / "examples" / name, work / name, ignore=shutil.ignore_patterns("bin", "obj"))
    for name in ("StoreApi", "OrdersApi"):
        subprocess.run([compiler, "build", name, "--release", "--no-cache"],
                       cwd=work, env=env, timeout=150, check=True)
        apps[name] = work / name / "bin/Release" / (name + EXE)
    return version, apps


def store(previous, candidate, db):
    with serve(previous, db, 1, 8, 4) as port, closing(client(port)) as conn:
        initial = request(conn, "POST", "/notes", dict(text="original"), 201)
        check(initial, dict(id=1, text="original", revision=1))
    # Zero budget makes the harness kill this process after the acknowledged update.
    with serve(candidate, db, 0, 8, 4) as port, closing(client(port)) as conn:
        check(request(conn, "GET", "/notes/1"), initial)
        updated = request(conn, "PUT", "/notes/1", dict(text="updated", revision=1))
        check(updated, dict(id=1, text="updated", revision=2))
    with serve(previous, db, 3, 8, 4) as port, closing(client(port)) as conn:
        check(request(conn, "GET", "/notes/1"), updated)
        request(conn, "PUT", "/notes/1", dict(text="stale", revision=1), 409)
        check(request(conn, "PUT", "/notes/1", dict(text="restored", revision=2)),
              dict(id=1, text="restored", revision=3))
    with closing(sqlite3.connect(db)) as sql:
        check(sql.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
        check(sql.execute("SELECT id, text, revision FROM notes").fetchall(), [(1, "restored", 3)])
    print("StoreApi recovered the acknowledged update after process termination and rollback.")


def orders(previous, candidate, work, bindir):
    files = credentials(work)
    with cluster(bindir) as env:
        old = Server(previous, files, env)
        new = Server(candidate, files, env)
        with old.serve(1), closing(old.client()) as conn:
            check(old.send(conn, "PUT", "/orders/7", 201, {"quantity": 3})[1], order(7, 3))
        with new.serve(3), closing(new.client()) as conn:
            check(new.send(conn, "GET", "/orders/7", 200)[1], order(7, 3))
            check(new.send(conn, "GET", "/stock", 200)[1], dict(available=61))
            new.send(conn, "DELETE", "/orders/7", 204)
        with old.serve(3), closing(old.client()) as conn:
            check(old.send(conn, "GET", "/orders/7", 200)[1], order(7, 3, "cancelled"))
            old.send(conn, "DELETE", "/orders/7", 204)
            check(old.send(conn, "GET", "/stock", 200)[1], dict(available=64))
        check(old.sql("SELECT id,quantity,cancelled FROM csxx_orders"), "7|3|t")
        check(old.sql("SELECT available FROM csxx_stock"), "64")
    print("OrdersApi preserved the cancellation and stock total across rollback and replay.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path, help="Previous SDK root containing bin and examples")
    parser.add_argument("candidate", type=Path, help="Candidate SDK root containing bin and examples")
    parser.add_argument("--bindir", type=Path, help="PostgreSQL server tools directory (or set PGBIN)")
    parser.add_argument("--replays", type=Path,
                        help="Also exercise trusted previous sources built by verify_upgrade.py")
    args = parser.parse_args()
    # Never send a test profile to a caller's configured output file.
    os.environ.pop("CSXX_GC_PROFILE", None)
    with TemporaryDirectory(prefix="csxx-rollback-") as folder:
        root = Path(folder).resolve()
        before, previous = build(args.previous, root / "previous")
        after, candidate = build(args.candidate, root / "candidate")
        if before == after:
            parser.error("Use two SDKs with different compiler versions")
        store(previous["StoreApi"], candidate["StoreApi"], root / "notes.db")
        orders(previous["OrdersApi"], candidate["OrdersApi"], root, args.bindir)
        if args.replays:
            for mode in ("cold", "warm", "uncached"):
                work = root / mode
                work.mkdir()
                old, new = (args.replays.resolve() / directory / mode for directory in ("r0", "r1"))
                store(old / ("StoreApi" + EXE), new / ("StoreApi" + EXE), work / "notes.db")
                orders(old / ("OrdersApi" + EXE), new / ("OrdersApi" + EXE), work, args.bindir)
                print(f"Unchanged previous sources passed rollback in {mode} mode.", flush=True)


if __name__ == "__main__":
    main()
