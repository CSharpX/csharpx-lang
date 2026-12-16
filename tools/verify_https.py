"""Check synchronous HTTPS writes after a peer leaves and reuse the listener slot."""
import argparse
from http.client import HTTPResponse
import os
from pathlib import Path
from queue import Queue
import shutil
import socket
import ssl
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread

from verify_orders_api import EXE, HOST, ROOT, credentials, tls_env
from verify_store_api import check


def exercise(proc, context):
    lines = Queue()

    def read_stdout():
        for line in proc.stdout:
            lines.put(line.strip())
        lines.put("")

    Thread(target=read_stdout, daemon=True).start()
    port = int(lines.get(timeout=15))
    for _ in range(2):
        # Keep the 8 MiB reply in flight until the peer disconnects. A
        # socket BIO write must fail locally without terminating the server.
        with socket.socket() as raw:
            raw.settimeout(10)
            raw.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
            raw.connect((HOST, port))
            with context.wrap_socket(raw, server_hostname=HOST) as peer:
                peer.sendall(b"GET /drop HTTP/1.1\r\nHost: localhost\r\n\r\n")
                check(lines.get(timeout=15), "writing")

    with socket.create_connection((HOST, port), timeout=10) as raw:
        with context.wrap_socket(raw, server_hostname=HOST) as peer:
            body = "echo \U0001f680".encode() * 32768
            peer.sendall(b"POST /echo HTTP/1.1\r\nHost: localhost\r\nContent-")
            peer.sendall(f"Length: {len(body)}\r\n\r\n".encode() + body[:7])
            peer.sendall(body[7:])
            with HTTPResponse(peer) as response:
                response.begin()
                check(response.status, 200)
                check(response.getheader("Connection"), "keep-alive")
                if response.read() != body:
                    raise RuntimeError("Split HTTPS request did not round-trip")
            peer.sendall(b"GET /last HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            with HTTPResponse(peer) as response:
                response.begin()
                check(response.status, 200)
                check(response.getheader("Connection"), "close")
                check(response.read(), b"done")


def verify(compiler):
    with TemporaryDirectory(prefix="CSharpX HTTPS disconnect ") as folder:
        work = Path(folder)
        source = work / "Probe.csxx"
        shutil.copyfile(ROOT / "tests/native/tls_disconnect.csxx", source)
        subprocess.run([compiler.resolve(), "build", source, "--release", "--no-cache"],
                       cwd=work, timeout=120, check=True)
        exe = work / "bin/Release" / ("Probe" + EXE)
        cert, key, _ = credentials(work)
        context = ssl.create_default_context(cafile=str(cert))
        env = tls_env(dict(os.environ, CSXX_WORKERS="1", CSXX_GC_STRESS="1", CSXX_GC_STATS="0"))
        with subprocess.Popen([exe, cert, key], env=env, cwd=work, text=True,
                              stdout=subprocess.PIPE, stdin=subprocess.DEVNULL) as proc:
            try:
                exercise(proc, context)
                check(proc.wait(timeout=15), 0)
            except Exception as error:
                if proc.poll() is not None:
                    raise RuntimeError(f"HTTPS probe exited with status {proc.returncode}") from error
                raise
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=10)
    print("Verified HTTPS disconnect recovery, split UTF-8 echo and Keep-Alive with one slot.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    verify(parser.parse_args().compiler)
