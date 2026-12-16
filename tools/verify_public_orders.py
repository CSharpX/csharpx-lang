"""Verify a six-request read-only stock service locally or via a temporary HTTPS relay.

The only route is GET /stock. No client credentials, user data, management
or write endpoints are involved. Use --public only on an isolated test host.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from http.client import HTTPSConnection
import ipaddress
import json
import os
from pathlib import Path
from queue import Empty, Queue
import re
import shutil
import socket
import ssl
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread, Timer
from time import monotonic, sleep

from verify_orders_api import EXE, ROOT, credentials, tls_env
from verify_store_api import check
from with_postgres import cluster


@contextmanager
def tunnel(relay, cert, port):
    # Keep unrelated settings, user config, and the DB password file out
    # of the relay environment. Do not persist logs or echo its hostname.
    with TemporaryDirectory(prefix="csxx-relay-") as home:
        env = dict(PATH=os.defpath, HOME=home, TMPDIR=home, XDG_CONFIG_HOME=home)
        args = [relay, "tunnel", "--no-autoupdate", "--metrics", "127.0.0.1:0",
                "--grace-period", "2s", "--origin-ca-pool", str(cert),
                "--url", f"https://127.0.0.1:{port}"]
        ready = Queue()

        def monitor(stream):
            host = None
            connected = False
            for line in stream:
                match = re.search(r"https://([a-z0-9-]+\.trycloudflare\.com)\b", line)
                if match:
                    host = match[1]
                if "Registered tunnel connection" in line:
                    connected = True
                if host and connected:
                    ready.put(host)
                    host = None
                if " ERR " in line:
                    # Report stage only. Relay diagnostics can contain URLs.
                    stage = next((s for s in ("x509", "handshake", "timeout", "connection refused",
                                              "DNS", "canceled", "closed") if s in line), "transport")
                    print(f"Relay diagnostic ({stage}).", flush=True)
            ready.put(None)

        with subprocess.Popen(args, cwd=home, env=env, stdin=subprocess.DEVNULL, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as proc:
            reader = Thread(target=monitor, args=(proc.stdout,), daemon=True)
            reader.start()
            opened = monotonic()
            limit = Timer(120, proc.kill)
            limit.start()
            try:
                try:
                    host = ready.get(timeout=45)
                except Empty:
                    host = None
                if not host or proc.poll() is not None:
                    raise RuntimeError("Public relay did not reach readiness")
                print("Relay registered. Waiting for public DNS.", flush=True)
                wait_for_dns(host, opened + 90)
                yield host
                check(proc.poll(), None)
            finally:
                limit.cancel()
                limit.join()
                if proc.poll() is None:
                    proc.terminate()
                try:
                    proc.wait(timeout=6)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
                reader.join(timeout=5)
                check(reader.is_alive(), False)
                print("Relay stopped.", flush=True)


def wait_for_dns(host, until):
    # A registered relay can precede DNS publication. Avoid caching a
    # negative answer immediately, then wait within the same watchdog.
    sleep(10)
    while True:
        try:
            addresses = socket.getaddrinfo(host, 443, type=socket.SOCK_STREAM)
        except socket.gaierror as error:
            if error.errno not in (socket.EAI_NONAME, socket.EAI_AGAIN) or monotonic() >= until:
                raise
            sleep(min(5, max(0, until - monotonic())))
            continue
        if not addresses or not all(ipaddress.ip_address(row[4][0]).is_global for row in addresses):
            raise RuntimeError("Public endpoint did not resolve to public addresses")
        print("Public DNS ready. Checking HTTPS.", flush=True)
        return


def exercise(host, port, context):
    def query():
        with closing(HTTPSConnection(host, port, context=context, timeout=8)) as client:
            client.connect()
            protocol = client.sock.version()
            client.request("GET", "/stock", headers={"Cache-Control": "no-cache",
                           "Accept": "application/json", "User-Agent": "CSharpX-StockVerification/0.29"})
            response = client.getresponse()
            raw = response.read(1024)
            if response.status >= 500:
                raise ConnectionError(f"Relay unavailable ({response.status})")
            check(response.status, 200)
            check(response.getheader("Content-Type", "").split(";")[0], "application/json")
            check(json.loads(raw), {"available": 64})
            return protocol

    until = monotonic() + 25
    while True:
        try:
            protocol = query()
            break
        except ssl.SSLCertVerificationError:
            raise
        except OSError as error:
            print(f"Waiting for ingress ({type(error).__name__}).", flush=True)
            if monotonic() >= until:
                raise
            sleep(1)
    with ThreadPoolExecutor(max_workers=5) as pool:
        jobs = [pool.submit(query) for _ in range(5)]
        for job in jobs:
            check(job.result(), protocol)
    print(f"Verified six GET /stock responses over {protocol}.", flush=True)


def run(args, root, relay):
    for name in ("OrdersApi", "CSharpX.Routing"):
        shutil.copytree(ROOT / "examples" / name, root / name,
                        ignore=shutil.ignore_patterns("bin", "obj"))
    # Compile a separate entry point with just the stock query.
    app = root / "OrdersApi"
    shutil.copyfile(ROOT / "tests/native/public_stock.csxx", app / "Program.csxx")
    subprocess.run([args.compiler.resolve(), "build", app, "--release", "--no-cache"],
                   cwd=root, timeout=150, check=True)
    exe = app / "bin/Release" / ("OrdersApi" + EXE)
    cert, key, _ = credentials(root)
    with cluster(args.bindir) as env:
        output = root / "stdout"
        with output.open("wb") as stdout, subprocess.Popen(
                [exe, cert, key, "6"], cwd=root, env=tls_env(env), stdout=stdout,
                stderr=subprocess.PIPE, text=True, stdin=subprocess.DEVNULL) as proc:
            try:
                until = monotonic() + 30
                while not output.read_bytes().endswith(b"\n"):
                    if proc.poll() is not None or monotonic() >= until:
                        raise RuntimeError("Stock service failed to start")
                    sleep(0.02)
                match = re.fullmatch(r"Listening on https://127\.0\.0\.1:(\d+)", output.read_text().strip())
                if not match:
                    raise RuntimeError("Expected loopback HTTPS")
                port = int(match[1])
                if relay:
                    with tunnel(relay, cert, port) as host:
                        exercise(host, 443, ssl.create_default_context())
                else:
                    exercise("127.0.0.1", port, ssl.create_default_context(cafile=str(cert)))
                _, logs = proc.communicate(timeout=15)
                check(proc.returncode, 0)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
        rows = sorted((json.loads(line) for line in logs.splitlines()), key=lambda r: r["id"])
        check(rows, [dict(event="http.response", id=i, method="GET", status=200) for i in range(1, 7)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--bindir", type=Path)
    parser.add_argument("--public", action="store_true", help="Allow the temporary public HTTPS endpoint")
    args = parser.parse_args()
    relay = shutil.which("cloudflared") if args.public else None
    if args.public and (not relay or os.name != "posix"):
        parser.error("Run on a disposable Unix host with cloudflared installed")
    with TemporaryDirectory(prefix="csxx-stock-") as directory:
        run(args, Path(directory), relay)
    print("Verified six origin log entries and clean shutdown. Temporary database removed.")


if __name__ == "__main__":
    main()
