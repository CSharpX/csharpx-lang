"""Check the native HTTPS OrdersApi against an isolated PostgreSQL cluster."""
import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import ssl
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Lock, Thread
from time import monotonic, sleep

from verify_store_api import check
from with_postgres import EXE, cluster, programs

ROOT = Path(__file__).resolve().parents[1]
HOST = "127.0.0.1"


def build(compiler, work, examples=ROOT / "examples"):
    for name in ("OrdersApi", "CSharpX.Routing"):
        shutil.copytree(examples / name, work / name, ignore=shutil.ignore_patterns("bin", "obj"))
    subprocess.run([compiler.resolve(), "build", work / "OrdersApi", "--release", "--no-cache"],
                   cwd=work, check=True, timeout=150)
    return work / "OrdersApi/bin/Release" / ("OrdersApi" + EXE)


def tls_env(env):
    settings = dict(env)
    if os.name == "nt":
        # Use the same OpenSSL distribution in the standalone HTTPS probe
        # and in the process that loads libpq. Git's DLLs can depend on
        # libraries outside the native loader's search directories.
        if "CSXX_LIBSSL" in settings:
            return settings
        dirs = []
        if "CSXX_LIBPQ" in env:
            dirs.append(Path(env["CSXX_LIBPQ"]).parent)
        else:
            try:
                dirs.append(programs(None))
            except RuntimeError:
                pass  # The standalone probe does not require PostgreSQL.
        dirs.append(Path(os.environ["ProgramFiles"]) / "OpenSSL-Win64/bin")
        for folder in dirs:
            for suffix in ("-x64.dll", ".dll"):
                library = folder / ("libssl-3" + suffix)
                crypto = folder / ("libcrypto-3" + suffix)
                if library.is_file() and crypto.is_file():
                    settings["CSXX_LIBSSL"] = str(library.resolve())
                    print(f"Using native OpenSSL pair in {folder}.", flush=True)
                    return settings
        raise RuntimeError("Set CSXX_LIBSSL to the absolute path of the OpenSSL 3 DLL.")
    elif sys.platform == "darwin":
        options = [Path(d) / "opt/openssl@3/lib/libssl.3.dylib" for d in ("/opt/homebrew", "/usr/local")]
    else:
        options = []
    for p in options:
        if p.is_file():
            settings.setdefault("CSXX_LIBSSL", str(p.resolve()))
            break
    return settings


def credentials(work):
    # One fresh self-signed identity, trusted only by this test client.
    chain, key, token = [work / name for name in ("cert.pem", "key.pem", "token")]
    config = work / "test.cnf"
    config.write_text("[req]\ndistinguished_name=dn\nprompt=no\nx509_extensions=ext\n"
                      "[dn]\nCN=localhost\n[ext]\nsubjectAltName=IP:127.0.0.1\n"
                      "basicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n", encoding="ascii")
    subprocess.run(["openssl", "req", "-newkey", "rsa:2048", "-sha256", "-nodes", "-x509",
                    "-config", config, "-days", "3", "-keyout", key, "-out", chain],
                   stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, check=True, timeout=45)
    key.chmod(0o600)
    token.write_text(secrets.token_hex(32) + "\n", encoding="ascii")
    token.chmod(0o600)
    return chain, key, token


class Logs:
    """Drain stdout-independent access logs without retaining request data."""
    def __init__(self):
        self.counts = Counter()
        self.invalid = False
        self.ids = 0

    def read(self, stream):
        for line in stream:
            try:
                row = json.loads(line)
                if (set(row) != {"id", "method", "status", "event"} or row["event"] != "http.response"
                        or row["method"] not in {"GET", "PUT", "DELETE", "POST"}
                        or type(row["id"]) is not int or type(row["status"]) is not int):
                    self.invalid = True
                    continue
                self.ids += row["id"]
                self.counts[row["method"], row["status"]] += 1
            except (ValueError, TypeError, KeyError):
                self.invalid = True


class Server:
    def __init__(self, exe, files, env):
        self.exe, self.files, self.env = exe, files, tls_env(env)
        self.token = files[2].read_text(encoding="ascii").strip()
        self.context = ssl.create_default_context(cafile=str(files[0]))
        self.context.minimum_version = ssl.TLSVersion.TLSv1_2
        self.work = files[0].parent

    def sql(self, statement):
        psql = shutil.which("psql" + EXE, path=self.env["PATH"])
        if not psql:
            raise FileNotFoundError("Missing PostgreSQL client")
        return subprocess.check_output([psql, "-X", "-w", "-At", "-v", "ON_ERROR_STOP=1", "-c", statement],
                                       env=self.env, timeout=30, text=True).strip()

    def client(self):
        return HTTPSConnection(HOST, self.port, context=self.context, timeout=20)

    @contextmanager
    def serve(self, budget, stress=False, **overrides):
        self.lock = Lock()
        self.logs = Logs()
        self.replies = Counter()
        env = dict(self.env, CSXX_WORKERS="4", CSXX_GC_STRESS=str(int(stress)), CSXX_GC_STATS="0")
        env.update(overrides)
        output = self.work / "stdout"
        with output.open("wb") as stdout:
            proc = subprocess.Popen([self.exe, *self.files, "0", str(budget)], env=env, cwd=self.work,
                                    stdin=subprocess.DEVNULL, stdout=stdout, stderr=subprocess.PIPE)
            reader = Thread(target=self.logs.read, args=(proc.stderr,), daemon=True)
            reader.start()
            try:
                until = monotonic() + 30
                while not output.read_bytes().endswith(b"\n"):
                    if proc.poll() is not None or monotonic() > until:
                        raise RuntimeError(f"OrdersApi failed to start (exit={proc.poll()}). Check libpq and OpenSSL 3.")
                    sleep(0.02)
                match = re.fullmatch(r"Listening on https://127\.0\.0\.1:(\d+)", output.read_text().strip())
                if not match:
                    raise RuntimeError("Missing HTTPS readiness message")
                self.port = int(match[1])
                yield proc
                check(proc.wait(timeout=30), 0)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=10)
                reader.join(timeout=5)
                proc.stderr.close()
        check(reader.is_alive(), False)
        check(self.logs.invalid, False)
        check(sum(self.replies.values()), budget)
        check(self.logs.counts, self.replies)
        check(self.logs.ids, budget * (budget + 1) // 2)

    def send(self, c, method, path, expected, data=None, token=True):
        headers = {"Content-Type": "application/json"}
        if token:
            headers["Authorization"] = "Bearer " + (self.token if token is True else token)
        payload = json.dumps(data).encode() if isinstance(data, dict) else data
        c.request(method, path, payload, headers)
        response = c.getresponse()
        raw = response.read()
        if response.status not in (expected if isinstance(expected, tuple) else (expected,)):
            raise RuntimeError(f"Unexpected {method} status {response.status}, expected {expected}")
        if response.status == 401:
            check(response.getheader("WWW-Authenticate"), "Bearer")
        check(response.getheader("Content-Type"), "application/json")
        if response.status == 204:
            check(raw, b"")
        value = json.loads(raw) if raw else None
        if response.status >= 400:
            check(isinstance(value.get("error"), str), True)
        with self.lock:
            self.replies[method, response.status] += 1
        return response.status, value


def order(key, amount, state="reserved"):
    return dict(id=key, quantity=amount, state=state)


def verify(s):
    chain, key, token = s.files
    for bad in [(chain, chain, token), (key, key, token), (chain, key, chain)]:
        invalid = subprocess.run([s.exe, *bad, "0", "1"], env=s.env, capture_output=True,
                                 stdin=subprocess.DEVNULL, timeout=15)
        check(invalid.returncode, 1)
        check(invalid.stdout, b"")
        check(s.token.encode() in invalid.stderr, False)

    def put(i):
        with closing(s.client()) as c:
            code, value = s.send(c, "PUT", "/orders/7", (200, 201), {"quantity": 3})
            check(value, order(7, 3))
            return code

    clients = 16
    with s.serve(clients + 13, stress=True):
        # Verify client trust, one incomplete handshake, persistent TLS and
        # the ability to continue after a non-TLS connection is closed.
        with socket.create_connection((HOST, s.port), timeout=5) as plain:
            plain.sendall(b"GET /stock HTTP/1.1\r\nHost: localhost\r\n\r\n")
            try:
                if plain.recv(32).startswith(b"HTTP/"):
                    raise RuntimeError("Unexpected plaintext response")
            except ConnectionResetError:
                pass
        with closing(HTTPSConnection(HOST, s.port, timeout=10)) as untrusted:
            try:
                untrusted.connect()
            except ssl.SSLCertVerificationError:
                pass
            else:
                raise RuntimeError("Unexpected trust for test issuer")
        with socket.create_connection((HOST, s.port), timeout=5), closing(s.client()) as c:
            s.send(c, "GET", "/stock", 401, token=False)
            peer = c.sock
            if peer is None or peer.version() not in ("TLSv1.2", "TLSv1.3"):
                raise RuntimeError("Missing TLS session")
            s.send(c, "GET", "/missing", 401, token="0" * 64)
            s.send(c, "PUT", "/orders/7", 413, b"x" * 257)
            s.send(c, "PUT", "/orders/7", 400, {"quantity": 0})
            s.send(c, "GET", "/orders/7", 404)
            check(s.send(c, "GET", "/stock", 200)[1], {"available": 64})
            check(c.sock is peer, True)
        with ThreadPoolExecutor(clients) as pool:
            check(Counter(pool.map(put, range(clients))), {201: 1, 200: clients - 1})
        with closing(s.client()) as c:
            s.send(c, "PUT", "/orders/7", 409, {"quantity": 5})
            s.send(c, "PUT", "/orders/8", 409, {"quantity": 64})
            s.send(c, "GET", "/orders/8", 404)
            check(s.send(c, "GET", "/stock", 200)[1], {"available": 61})
            # Abort the stock adjustment after the order is marked cancelled.
            s.sql("ALTER TABLE csxx_stock ADD CONSTRAINT block_restore CHECK (available < 64)")
            s.send(c, "DELETE", "/orders/7", 503)
            check(s.send(c, "GET", "/orders/7", 200)[1], order(7, 3))
            s.sql("ALTER TABLE csxx_stock DROP CONSTRAINT block_restore")
            check(s.send(c, "GET", "/stock", 200)[1], {"available": 61})
    with s.serve(5), closing(s.client()) as c:
        check(s.send(c, "GET", "/orders/7", 200)[1], order(7, 3))
        s.send(c, "DELETE", "/orders/7", 204)
        s.send(c, "DELETE", "/orders/7", 204)
        check(s.send(c, "PUT", "/orders/7", 200, {"quantity": 3})[1], order(7, 3, "cancelled"))
        check(s.send(c, "GET", "/stock", 200)[1], {"available": 64})
    check(s.sql("SELECT id,quantity,cancelled FROM csxx_orders ORDER BY id"), "7|3|t")
    check(s.sql("SELECT available FROM csxx_stock"), "64")
    print("Verified HTTPS, certificate rejection, bearer auth, middleware, redacted logs, "
          "16 concurrent clients, rollback and readback after service restart.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--bindir", type=Path)
    args = parser.parse_args()
    with TemporaryDirectory(prefix="CSharpX HTTPS ") as temp:
        work = Path(temp)
        exe = build(args.compiler, work)
        files = credentials(work)
        with cluster(args.bindir) as env:
            verify(Server(exe, files, env))
