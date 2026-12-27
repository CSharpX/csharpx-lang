"""Exercise CapacityApi on loopback with bounded admission and orderly shutdown."""

import argparse
from contextlib import ExitStack, closing, contextmanager
from http.client import HTTPConnection, HTTPResponse
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep


ROOT = Path(__file__).resolve().parents[1]
HOST = "127.0.0.1"
EXE = ".exe" if os.name == "nt" else ""


def check(actual, expected):
    if actual != expected:
        raise RuntimeError(f"Expected {expected!r}, got {actual!r}")


@contextmanager
def serve(exe, slots, reuse, workers, stress):
    env = dict(os.environ, CSXX_WORKERS=str(workers), CSXX_GC_STRESS=str(int(stress)),
               CSXX_GC_STATS="0", CSXX_MAX_JOBS="64")
    with TemporaryDirectory(prefix="CSharpX capacity ") as tmp:
        out, err = Path(tmp, "stdout"), Path(tmp, "stderr")
        with out.open("wb") as stdout, err.open("wb") as stderr:
            process = subprocess.Popen([exe, "0", str(slots), str(int(reuse))],
                                       stdout=stdout, stderr=stderr, env=env, cwd=tmp)
            try:
                deadline = monotonic() + 15
                while not (banner := out.read_bytes()).endswith(b"\n"):
                    if process.poll() is not None or monotonic() > deadline:
                        raise RuntimeError("No startup banner")
                    sleep(0.01)
                match = re.fullmatch(rb"Listening on http://127\.0\.0\.1:(\d+)\r?\n", banner)
                if not match or not 0 < int(match[1]) <= 65535:
                    raise RuntimeError(f"Invalid banner {banner!r}")
                yield int(match[1])
                check(process.wait(timeout=10), 0)
                check(err.read_bytes(), b"")
                check(out.read_bytes(), banner)
            except Exception as error:
                raise RuntimeError(f"CapacityApi exited {process.poll()} with {slots} slots, "
                                   f"{workers} workers, stderr={err.read_bytes()!r}") from error
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=5)


def client(port):
    return HTTPConnection(HOST, port, timeout=10)


def read(reply, status, expected, persistent=False, media="text/plain"):
    body = reply.read()
    check((reply.status, body), (status, expected))
    check(reply.getheader("Content-Length"), str(len(expected)))
    check(reply.getheader("Content-Type"), media)
    check(reply.getheader("Connection"), "keep-alive" if persistent else "close")


def request(connection, path, expected, *, data=None, status=200, persistent=False,
            media="text/plain", close=False):
    headers = {"Connection": "close" if close else "keep-alive"}
    if data is not None:
        headers["Content-Type"] = "application/json"
    connection.request("GET" if data is None else "POST", path, data, headers)
    read(connection.getresponse(), status, expected, persistent, media)


def stop(port):
    with closing(client(port)) as conn:
        request(conn, "/stop", b"bye", data=b"")


@contextmanager
def pending_upload(port):
    with socket.create_connection((HOST, port), timeout=10) as conn:
        # Receiving the interim response proves an exchange is occupied.
        conn.sendall(b"POST /sum HTTP/1.1\r\nHost: localhost\r\nContent-Length: 6\r\n"
                     b"Expect: 100-continue\r\n\r\n")
        with conn.makefile("rb") as stream:
            check(stream.readline(128), b"HTTP/1.1 100 Continue\r\n")
            check(stream.readline(128), b"\r\n")
        yield conn


def verify_bodies(exe):
    with serve(exe, 4, True, 4, False) as port, closing(client(port)) as conn:
        request(conn, "/fixed", b"ok", persistent=True)
        peer = conn.sock
        if peer is None:
            raise RuntimeError("Missing persistent connection")
        for data in (b"null", b"[]", b"[1,]", b"[2147483648]", b"[" + b"0," * 4096 + b"1]"):
            request(conn, "/sum", b"invalid", data=data, status=400, persistent=True)
        request(conn, "/sum", b'{"count":3,"sum":4294967293}',
                data=b"[2147483647,2147483647,-1]", persistent=True, media="application/json")
        request(conn, "/sum", b'{"count":4096,"sum":-8796093022208}',
                data=b"[" + b"-2147483648," * 4095 + b"-2147483648]",
                persistent=True, media="application/json")
        request(conn, "/other", b"missing", status=404, persistent=True)
        check(conn.sock is peer, True)
        request(conn, "/health", b"ok", close=True)
        check(conn.sock, None)
        stop(port)


def verify_slow_client(exe):
    with serve(exe, 1, False, 1, True) as port, closing(client(port)) as conn:
        with pending_upload(port) as slow:
            request(conn, "/health", b"ok")
            slow.sendall(b"[7,-2]")
            reply = HTTPResponse(slow)
            reply.begin()
            read(reply, 200, b'{"count":2,"sum":5}', media="application/json")

        # A stalled read must not prevent /stop or delay process exit for
        # the full 15-second listener timeout. Keep it open until EOF.
        with pending_upload(port) as held:
            stop(port)
            try:
                check(held.recv(1), b"")
            except (ConnectionAbortedError, ConnectionResetError):
                pass


def wait_for_timers(control, count):
    deadline = monotonic() + 10
    while True:
        control.request("GET", "/waiting")
        result = control.getresponse()
        waiting = int(result.read())
        check(result.status, 200)
        if waiting == count:
            return
        if monotonic() >= deadline:
            raise RuntimeError(f"Expected {count} timers, observed {waiting}")
        sleep(0.01)


def verify_disconnects(exe):
    # No sleeps or guessed races. The 100 response confirms each upload
    # reached the listener. Drop it mid-body and check the next exchange.
    with serve(exe, 2, True, 1, True) as port, closing(client(port)) as conn:
        for _ in range(16):
            with pending_upload(port) as broken:
                broken.sendall(b"[4,")
            request(conn, "/health", b"ok", persistent=True)
        request(conn, "/sum", b'{"count":2,"sum":42}', data=b"[40,2]",
                media="application/json", close=True)
        stop(port)


def verify_overload(exe, slots):
    with serve(exe, slots, True, 1, True) as port, ExitStack() as resources:
        control = resources.enter_context(closing(client(port)))
        holds = [resources.enter_context(closing(client(port))) for _ in range(slots)]
        for holder in holds:
            holder.request("GET", "/hold")
        wait_for_timers(control, slots)
        request(control, "/fixed", b"busy", status=503)
        request(control, "/sum", b"busy", status=503, data=b"[1,2]")
        request(control, "/health", b"ok", persistent=True)
        request(control, "/release", b"released", data=b"", persistent=True)
        for holder in holds:
            read(holder.getresponse(), 200, b"released", persistent=True)
        request(control, "/waiting", b"0", persistent=True)
        request(control, "/sum", b'{"count":2,"sum":42}', data=b"[40,2]",
                persistent=True, media="application/json")
        # Check a second generation on a previously held connection. Stop
        # must release a timer and drain its reply before closing sockets.
        holds[0].request("GET", "/hold")
        wait_for_timers(control, 1)
        stop(port)
        read(holds[0].getresponse(), 200, b"released", persistent=True)


def verify_capacity_api(executable):
    exe = Path(executable).resolve()
    for args in [("-1",), ("0", "0"), ("0", "17"), ("0", "1", "2")]:
        result = subprocess.run([exe, *args], capture_output=True, timeout=10)
        if result.returncode != 2 or b"Usage: CapacityApi" not in result.stderr:
            raise RuntimeError(f"Invalid CLI behavior {result!r}")
    verify_bodies(exe)
    verify_slow_client(exe)
    verify_disconnects(exe)
    for slots in (1, 2, 4, 8, 16):
        verify_overload(exe, slots)
    print("Verified CapacityApi bodies, reuse, slow clients, disconnects, overload, recovery and shutdown.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/release" / ("csxx" + EXE))
    parser.add_argument("--project", type=Path, default=ROOT / "examples/CapacityApi")
    args = parser.parse_args()
    with TemporaryDirectory(prefix="CSharpX capacity build ") as temp:
        folder = Path(temp, "CapacityApi")
        shutil.copytree(args.project, folder, ignore=shutil.ignore_patterns("bin", "obj"))
        subprocess.run([args.compiler.resolve(), "build", folder, "--release"], check=True, timeout=120)
        verify_capacity_api(folder / "bin/Release" / ("CapacityApi" + EXE))
