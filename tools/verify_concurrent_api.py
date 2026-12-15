"""End-to-end checks for the native ConcurrentApi application over IPv4 loopback."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from http.client import HTTPConnection, HTTPResponse
import json
import os
from pathlib import Path
import re
import socket
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep


HOST = "127.0.0.1"


@contextmanager
def serve(executable, requests, slots, workers, stress):
    """Start a server with an exact budget. Every run must exit on its own."""
    env = dict(os.environ, CSXX_WORKERS=str(workers), CSXX_FILE_WORKERS="1",
               CSXX_GC_STRESS=str(int(stress)), CSXX_GC_STATS="0")
    with TemporaryDirectory(prefix="CSharpX ConcurrentApi ") as temp:
        out = Path(temp) / "stdout"
        err = Path(temp) / "stderr"
        with out.open("wb") as stdout, err.open("wb") as stderr:
            child = subprocess.Popen(
                [Path(executable).resolve(), "0", str(requests), str(slots)],
                env=env, cwd=temp, stdout=stdout, stderr=stderr,
            )
            try:
                deadline = monotonic() + 15
                while not (banner := out.read_bytes()).endswith(b"\n"):
                    if child.poll() is not None or monotonic() >= deadline:
                        raise RuntimeError("Server did not report a port")
                    sleep(0.01)
                match = re.fullmatch(rb"Listening on http://127\.0\.0\.1:(\d+)\r?\n", banner)
                if not match or not 0 < int(match[1]) <= 65535:
                    raise RuntimeError(f"Invalid startup message: {banner!r}")
                yield int(match[1])
                if child.wait(timeout=10) or err.read_bytes():
                    raise RuntimeError("Expected a clean server shutdown")
            except Exception as error:
                raise RuntimeError(
                    f"ConcurrentApi exit={child.poll()}, {requests} requests, "
                    f"{slots} slots, {workers} workers, stderr={err.read_bytes()!r}"
                ) from error
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait(timeout=5)


def exchange(port, method, path, body=None, allow=None):
    connection = HTTPConnection(HOST, port, timeout=10)
    try:
        headers = {"Content-Type": "application/json"} if method == "POST" else {}
        connection.request(method, path, body, headers)
        reply = connection.getresponse()
        check(reply.getheader("Allow"), allow)
        return reply.status, reply.getheader("Content-Type"), reply.read()
    finally:
        connection.close()


def post(port, path, body):
    return exchange(port, "POST", path, body)


def decode(reply, expected):
    code, media, body = reply
    if code != expected or media != "application/json":
        raise RuntimeError(f"Expected JSON HTTP {expected}, got {reply!r}")
    if code == 204 and not body:
        return None
    return json.loads(body)


def get(port, path, code=200):
    return decode(exchange(port, "GET", path), code)


def check(actual, expected):
    if actual != expected:
        raise RuntimeError(f"Expected {expected!r}, got {actual!r}")


def summary(number, values):
    return dict(id=number, count=len(values), sum=sum(values), min=min(values), max=max(values))


def verify_overlap(executable):
    # Five complete requests plus a fixed budget of health probes. No
    # response to the slow POST is possible until the other operations finish.
    probes = 10
    with serve(executable, 5 + probes, 3, 1, True) as port, \
            socket.create_connection((HOST, port), timeout=10) as slow, \
            ThreadPoolExecutor(max_workers=1) as pool:
        body = b"[7,-2]"
        # A one-byte first receive is shorter than the header delimiter.
        slow.sendall(b"P")
        sleep(0.05)
        slow.sendall(b"OST /reports HTTP/1.1\r\nHost: localhost\r\n"
                     b"Expect: 100-continue\r\nContent-Type: application/json\r\n"
                     b"Content-Length: 6\r\n\r\n")
        interim = b""
        while not interim.endswith(b"\r\n\r\n"):
            part = slow.recv(256)
            if not part or len(interim) > 1024:
                raise RuntimeError("Missing 100 Continue")
            interim += part
        check(interim, b"HTTP/1.1 100 Continue\r\n\r\n")

        event = pool.submit(post, port, "/events/next", b"")
        for used in range(1, probes + 1):
            health = get(port, "/health")
            if health["waiting"] == 1:
                break
            sleep(0.02)
        else:
            raise RuntimeError("The consumer did not suspend while health checks succeeded")
        if event.done():
            raise RuntimeError("The consumer finished before publication")

        first = summary(1, [2147483647, 2147483647, -1])
        check(decode(post(port, "/reports", b"[2147483647,2147483647,-1]"), 201), first)
        check(decode(event.result(timeout=10), 200), first)
        check(get(port, "/reports/1"), first)

        slow.sendall(body)
        response = HTTPResponse(slow)
        response.begin()
        second = summary(2, [7, -2])
        check(decode((response.status, response.getheader("Content-Type"), response.read()), 201), second)
        check(decode(post(port, "/events/next", b""), 200), second)
        for _ in range(probes - used):
            check(get(port, "/health"), dict(ok=True, published=2, waiting=0, dropped=0))


def verify_validation(executable):
    invalid = [b"null", b"[1,]", b"[]", b'[1,"bad"]', b"[2147483648]",
               b"[" + b"0," * 4096 + b"0]"]
    with serve(executable, len(invalid) + 10, 1, 1, False) as port:
        # An invalid HTTP frame closes its own slot without consuming the
        # application's request budget. The next accept must still work.
        with socket.create_connection((HOST, port), timeout=10) as bad:
            bad.sendall(b"GET /health HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n")
            try:
                check(bad.recv(1), b"")
            except (ConnectionAbortedError, ConnectionResetError):
                pass
        for data in invalid:
            check(decode(post(port, "/reports", data), 400),
                  {"error": "expected 1 to 4096 integers"})
        check(decode(post(port, "/reports", b" " * 65537), 413), {"error": "report too large"})
        check(get(port, "/unknown", 404), {"error": "route not found"})
        check(decode(post(port, "/events/next", b""), 503), {"error": "no free event wait slot"})
        check(decode(post(port, "/reports", b"[-1]"), 201), summary(1, [-1]))
        check(get(port, "/reports/01", 404), {"error": "route not found"})
        for path in ("/health", "/reports/1"):
            check(decode(exchange(port, "POST", path, b"", "GET"), 405), {"error": "use GET"})
        for path in ("/reports", "/events/next"):
            check(decode(exchange(port, "GET", path, allow="POST"), 405), {"error": "use POST"})
        boundary = [-2147483648] * 4096
        check(decode(post(port, "/reports", json.dumps(boundary).encode()), 201), summary(2, boundary))


def verify_history(executable):
    count = 140
    with serve(executable, count + 32 + 7, 8, 4, True) as port, \
            ThreadPoolExecutor(max_workers=8) as pool:
        inputs = [[i, -2 * i, i * i] for i in range(count)]
        jobs = [pool.submit(post, port, "/reports", json.dumps(row).encode()) for row in inputs]
        published = {}
        for job, row in zip(jobs, inputs):
            result = decode(job.result(timeout=15), 201)
            check(result, summary(result["id"], row))
            published[result["id"]] = result
        check(sorted(published), list(range(1, count + 1)))
        check(get(port, "/health"), dict(ok=True, published=count, dropped=count - 32, waiting=0))
        check(get(port, "/reports/12", 404), {"error": "route not found"})
        check(get(port, "/reports/13"), published[13])
        check(get(port, "/reports/140"), published[140])

        for number in range(1, 33):
            check(decode(post(port, "/events/next", b""), 200), published[number])
        # A timed-out wait must unregister its read. The next publication
        # must remain available to a fresh consumer.
        check(decode(post(port, "/events/next", b""), 204), None)
        check(decode(post(port, "/reports", b"[42]"), 201), summary(count + 1, [42]))
        check(decode(post(port, "/events/next", b""), 200), summary(count + 1, [42]))


def verify_concurrent_api(executable):
    executable = Path(executable).resolve()
    for args in [("-1",), ("0", "0"), ("0", "1", "17")]:
        result = subprocess.run([executable, *args], capture_output=True, timeout=5)
        if result.returncode != 2 or b"Usage: ConcurrentApi" not in result.stderr:
            raise RuntimeError(f"Unexpected CLI behavior for {args!r}: {result!r}")
    verify_validation(executable)
    verify_overlap(executable)
    verify_history(executable)
    print("Verified ConcurrentApi overlap, JSON reports, bounded events, cancellation and expiry.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    verify_concurrent_api(parser.parse_args().executable)
