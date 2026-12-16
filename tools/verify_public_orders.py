"""Verify a six-request read-only stock service locally or via a temporary HTTPS relay.

The only route is GET /stock. No client credentials, user data, management
or write endpoints are involved. Use --public only on an isolated test host.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
from queue import Empty, Queue
import re
import shutil
import ssl
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread, Timer
from time import monotonic, sleep

from verify_orders_api import EXE, ROOT, credentials, tls_env
from verify_store_api import check
from with_postgres import cluster


def assigned_domain(line):
    """The login banner contains unrelated links. Trust only the registration event."""
    try:
        event = json.loads(line)
    except ValueError:
        return None
    if not isinstance(event, dict) or event.get("type") != "run.localhost.tunnel.registered":
        return None
    data = event.get("data")
    name = data.get("address") if isinstance(data, dict) else None
    if isinstance(name, str) and re.fullmatch(r"[a-z0-9-]{1,63}\.(?:app\.)?lhr\.life", name):
        return name
    raise ValueError("Unexpected relay endpoint")


@contextmanager
def tunnel(ssh, port):
    # No SSH agent, user configuration, database settings or credentials.
    # Verify the Ed25519 host key published at https://localhost.run/docs/security.
    # OpenSSH accepts the exact fingerprint as the answer to its host key prompt.
    with TemporaryDirectory(prefix="csxx-relay-") as folder:
        pin = Path(folder) / "confirm-host"
        fingerprint = "SHA256:pG6qrBxubYfWa1Zadu/V0NUgjEDiBds/7e2xzte/QNM"
        pin.write_text(f"""#!/bin/sh
case "$1" in
  *{fingerprint}*) echo "{fingerprint}" ;;
  *) exit 1 ;;
esac
""", encoding="ascii")
        pin.chmod(0o700)
        env = dict(PATH=os.defpath, HOME=folder, SSH_ASKPASS=str(pin), SSH_ASKPASS_REQUIRE="force")
        args = [ssh, "-T", "-F", "/dev/null", "-o", "PreferredAuthentications=none",
                "-o", "IdentityAgent=none", "-o", "ForwardAgent=no", "-o", "ForwardX11=no",
                "-o", "UserKnownHostsFile=" + folder + "/known_hosts", "-o", "GlobalKnownHostsFile=/dev/null",
                "-o", "HostKeyAlgorithms=ssh-ed25519", "-o", "StrictHostKeyChecking=ask",
                "-o", "ExitOnForwardFailure=yes", "-o", "ConnectTimeout=12", "-o", "ServerAliveInterval=5",
                "-R", f"80:127.0.0.1:{port}", "nokey@localhost.run", "--", "--output", "json"]
        ready = Queue()

        def monitor(stream):
            assigned = False
            try:
                for line in stream:
                    if not assigned and (host := assigned_domain(line)):
                        assigned = True
                        ready.put(host)
            except ValueError:
                pass
            finally:
                ready.put(None)

        with subprocess.Popen(args, cwd=folder, env=env, stdin=subprocess.DEVNULL, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as proc:
            reader = Thread(target=monitor, args=(proc.stdout,), daemon=True)
            reader.start()
            limit = Timer(100, proc.kill)
            limit.start()
            try:
                try:
                    host = ready.get(timeout=45)
                except Empty:
                    host = None
                if not host or proc.poll() is not None:
                    raise RuntimeError("No verified public endpoint. Check relay availability and host key.")
                # Allow the public name and certificate to propagate.
                sleep(8)
                yield host
                check(proc.poll(), None)
            finally:
                limit.cancel()
                limit.join()
                if proc.poll() is None:
                    proc.terminate()
                try:
                    proc.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
                reader.join(timeout=5)
                check(reader.is_alive(), False)
                print("Relay stopped.", flush=True)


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
    if relay:
        launch = [exe, "--edge"]
        scheme = "http"
    else:
        cert, key, _ = credentials(root)
        launch = [exe, cert, key]
        scheme = "https"
    with cluster(args.bindir) as env:
        output = root / "stdout"
        with output.open("wb") as stdout, subprocess.Popen(
                launch, cwd=root, env=tls_env(env), stdout=stdout,
                stderr=subprocess.PIPE, text=True, stdin=subprocess.DEVNULL) as proc:
            try:
                until = monotonic() + 30
                while not output.read_bytes().endswith(b"\n"):
                    if proc.poll() is not None or monotonic() >= until:
                        raise RuntimeError("Stock service failed to start")
                    sleep(0.02)
                match = re.fullmatch(rf"Listening on {scheme}://127\.0\.0\.1:(\d+)", output.read_text().strip())
                if not match:
                    raise RuntimeError("Expected loopback readiness")
                port = int(match[1])
                if relay:
                    with tunnel(relay, port) as host:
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
    relay = shutil.which("ssh") if args.public else None
    if args.public and (not relay or os.name != "posix"):
        parser.error("Run on a disposable Unix host with OpenSSH installed")
    with TemporaryDirectory(prefix="csxx-stock-") as directory:
        run(args, Path(directory), relay)
    print("Verified six origin log entries and clean shutdown. Temporary database removed.")


if __name__ == "__main__":
    main()
