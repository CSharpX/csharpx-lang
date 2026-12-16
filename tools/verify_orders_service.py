"""Run the JWT OrdersApi against an isolated PostgreSQL cluster with one worker."""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
import json
import os
from pathlib import Path
from queue import Queue
import re
import shutil
import ssl
import subprocess
from tempfile import TemporaryDirectory
from threading import Lock, Thread
from time import monotonic, sleep, time

from verify_jwt import signer
from verify_orders_api import EXE, Server, build, credentials, order
from verify_store_api import check
from with_postgres import cluster

ISSUER = "https://issuer.example"
AUDIENCE = "orders"
METRICS = {"requests", "completed", "in_flight", "accept_failures", "write_failures",
           "server_errors", "unauthorized", "forbidden", "rate_limited", "buffered_bytes", "draining"}


def check_metrics(row):
    check(set(row), METRICS)
    check(all(type(n) is int and n >= 0 for n in row.values()), True)
    check(row["requests"], row["completed"] + row["write_failures"] + row["in_flight"])


class Service(Server):
    @contextmanager
    def serve_signed(self, public_key, capacity=100):
        self.control = self.work / "control"
        self.events = Queue()
        self.replies = Counter()
        self.lock = Lock()
        logged = Counter()
        ids = []
        ready = Queue()
        errors = []

        def drain_output(stream):
            for line in stream:
                match = re.fullmatch(r"Listening on https://127\.0\.0\.1:(\d+)", line.strip())
                if match:
                    ready.put(int(match[1]))
                else:
                    errors.append("Unexpected output")
            ready.put(None)

        def drain_events(stream):
            for line in stream:
                try:
                    row = json.loads(line)
                    if row["event"] == "http.response":
                        check(set(row), {"event", "id", "method", "status"})
                        logged[row["method"], row["status"]] += 1
                        ids.append(row["id"])
                    else:
                        check(set(row), {"event", "metrics"} if row["event"] == "server.stopped"
                              else {"event"})
                        self.events.put(row)
                except (ValueError, KeyError, TypeError, RuntimeError):
                    errors.append("Invalid or unredacted log event")
            self.events.put({"event": "eof"})

        cmd = [self.exe, *self.files[:2], "--jwt", public_key, ISSUER, AUDIENCE,
               "--bind", "127.0.0.1", "--control", self.control, "--rate", str(capacity)]
        env = dict(self.env, CSXX_WORKERS="1", CSXX_GC_STRESS="1", CSXX_GC_STATS="0")
        with subprocess.Popen(cmd, env=env, cwd=self.work, text=True,
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            workers = [Thread(target=fn, args=(stream,), daemon=True) for fn, stream in
                       ((drain_output, proc.stdout), (drain_events, proc.stderr))]
            for thread in workers:
                thread.start()
            try:
                self.port = ready.get(timeout=30)
                if not self.port:
                    raise RuntimeError("JWT service did not reach readiness")
                yield proc
                check(proc.wait(timeout=20), 0)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=10)
                for thread in workers:
                    thread.join(timeout=5)
                    check(thread.is_alive(), False)
        check(errors, [])
        check(logged, self.replies)
        n = sum(logged.values())
        check(sorted(ids), list(range(1, n + 1)))
        row = self.event("server.stopped")["metrics"]
        check_metrics(row)
        check(row["requests"], n)
        check(row["completed"], n)
        check(row["draining"], 1)
        check(row["buffered_bytes"], 0)
        for status, name in [(401, "unauthorized"), (403, "forbidden"), (429, "rate_limited")]:
            check(row[name], sum(count for (_, code), count in logged.items() if code == status))
        self.event("eof")

    def event(self, expected):
        row = self.events.get(timeout=10)
        check(row["event"], expected)
        return row

    def command(self, suffix, text):
        temp = self.control.with_suffix(".tmp")
        temp.write_text(text, encoding="ascii")
        temp.replace(self.control.with_suffix(suffix))


@contextmanager
def hold_stock(s):
    """Hold a real row lock until the caller has observed the pending update."""
    psql = shutil.which("psql" + EXE, path=s.env["PATH"])
    with subprocess.Popen([psql, "-X", "-w", "-At", "-v", "ON_ERROR_STOP=1"], env=s.env,
                          text=True, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL) as proc:
        try:
            proc.stdin.write("BEGIN;\nSELECT id FROM csxx_stock WHERE id=1 FOR UPDATE;\n")
            proc.stdin.flush()
            until = monotonic() + 8
            while s.sql("SELECT count(*) FROM pg_stat_activity WHERE state='idle in transaction' "
                        "AND query LIKE 'SELECT id FROM csxx_stock%'") != "1":
                if proc.poll() is not None or monotonic() >= until:
                    raise RuntimeError("Did not acquire inventory row lock")
                sleep(0.02)
            yield
        finally:
            if proc.poll() is None:
                proc.stdin.write("ROLLBACK;\n\\q\n")
                proc.stdin.flush()
                proc.wait(timeout=10)


def verify(s, public, read, write, observe):
    with s.serve_signed(public), closing(s.client()) as c:
        s.send(c, "GET", "/stock", 401, token=False)
        s.send(c, "GET", "/metrics", 403, token=read)
        s.send(c, "PUT", "/orders/5", 403, {"quantity": 3}, token=read)
        check(s.send(c, "GET", "/stock", 200, token=read)[1], {"available": 64})
        metrics = s.send(c, "GET", "/metrics", 200, token=observe)[1]
        check_metrics(metrics)
        check(metrics["unauthorized"], 1)
        check(metrics["forbidden"], 2)
        check(metrics["draining"], 0)

        # Keep the original socket through failed and successful rotations.
        other = s.work / "replacement"
        other.mkdir()
        chain, key, _ = credentials(other)
        shutil.copyfile(chain, s.files[0])
        s.command(".reload", "1")
        s.event("tls.reload_failed")
        with closing(s.client()) as old:
            s.send(old, "GET", "/stock", 200, token=read)
        shutil.copyfile(key, s.files[1])
        s.command(".reload", "2")
        s.event("tls.reloaded")
        s.context = ssl.create_default_context(cafile=str(chain))
        with closing(s.client()) as fresh:
            s.send(fresh, "GET", "/stock", 200, token=read)

        # The only managed worker must remain available while PostgreSQL
        # waits. Draining must preserve the already accepted transaction.
        with ThreadPoolExecutor(1) as pool, closing(s.client()) as writer:
            with hold_stock(s):
                started = monotonic()
                result = pool.submit(s.send, writer, "PUT", "/orders/5", 201, {"quantity": 3}, write)
                until = monotonic() + 5
                while s.sql("SELECT count(*) FROM pg_stat_activity WHERE wait_event_type='Lock' "
                            "AND query LIKE 'UPDATE csxx_stock%'") != "1":
                    if result.done() or monotonic() >= until:
                        if result.done():
                            result.result()
                        raise RuntimeError(f"Expected a pending inventory update after {monotonic()-started:.3f}s")
                    sleep(0.01)
                metrics = s.send(c, "GET", "/metrics", 200, token=observe)[1]
                check(metrics["in_flight"] >= 2, True)
                check(result.done(), False)
                s.command(".stop", "stop")
                s.event("server.draining")
                if result.done():
                    result.result()
                    raise RuntimeError(f"Early write completion during drain after {monotonic()-started:.3f}s")
            check(result.result(timeout=10)[1], order(5, 3))
    check(s.sql("SELECT available FROM csxx_stock"), "61")
    check(s.sql("SELECT id,quantity FROM csxx_orders"), "5|3")

    # A persistent stop command must suppress readiness on restart.
    stopped = subprocess.run([s.exe, *s.files[:2], "--jwt", public, ISSUER, AUDIENCE,
                              "--control", s.control], cwd=s.work, env=s.env, capture_output=True,
                             text=True, timeout=20)
    check(stopped.returncode, 0)
    check(stopped.stdout, "")
    check(json.loads(stopped.stderr), {"event": "server.start_canceled"})
    s.control.with_suffix(".stop").unlink()
    s.control.with_suffix(".reload").unlink()
    with s.serve_signed(public, 2) as proc, closing(s.client()) as c:
        for _ in range(2):
            check(s.send(c, "GET", "/stock", 200, token=read)[1], {"available": 61})
        s.send(c, "GET", "/stock", 429, token=read)
        sleep(1.1)
        metrics = s.send(c, "GET", "/metrics", 200, token=observe)[1]
        check(metrics["rate_limited"], 1)
        if os.name == "nt":
            s.command(".stop", "stop")
        else:
            proc.terminate()  # SIGTERM, handled by this isolated test service.
        s.event("server.draining")
    check(s.sql("SELECT count(*) FROM pg_stat_activity WHERE backend_type='client backend' "
                "AND pid<>pg_backend_pid() AND datname=current_database()"), "0")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--bindir", type=Path)
    args = parser.parse_args()
    with TemporaryDirectory(prefix="CSharpX order service ") as folder:
        root = Path(folder)
        exe = build(args.compiler, root)
        files = credentials(root)
        public, sign = signer(root)
        claims = {"iss": ISSUER, "aud": AUDIENCE, "sub": "customer-7", "exp": int(time()) + 600}
        read, write, observe = [sign(dict(claims, scope=scope))
                                for scope in ("orders.read", "orders.write", "metrics.read")]
        with cluster(args.bindir) as env:
            verify(Service(exe, files, env), public, read, write, observe)
    print("Verified scoped JWT access, rate reset, metrics, rotation, one-worker progress and graceful shutdown.")


if __name__ == "__main__":
    main()
