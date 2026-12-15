"""Exercise the SDK's native applications without a public network service."""

import os
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic, sleep


class Receiver(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.reply(404 if self.path == "/missing" else 200, b"ready")

    def do_POST(self):
        content = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.posts.append((self.path, self.headers.get("Content-Type"), content))
        self.reply(201, content)

    def reply(self, status, data):
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def verify_api(api, http, env):
    bad_array = '{"error":"expected an array of integers"}'
    requests = [
        ("/health", None, 200, '{"ok":true}'),
        ("/sum", "[2147483647,8,-3]", 200, '{"count":3,"sum":2147483652}'),
        ("/sum", "[]", 200, '{"count":0,"sum":0}'),
        ("/sum", "[1,]", 400, bad_array),
        ("/sum", '[1,"bad"]', 400, bad_array),
        ("/sum", "null", 400, bad_array),
        ("/missing", None, 404, '{"error":"route not found"}'),
    ]
    with TemporaryDirectory(prefix="CSharpX Api ") as directory:
        # Poll the port announcement with a deadline. A readiness request
        # would count against the server's limit.
        stdout = Path(directory) / "api.stdout"
        stderr = Path(directory) / "api.stderr"
        with stdout.open("wb") as out, stderr.open("wb") as err:
            server = subprocess.Popen([api, "0", str(len(requests))], cwd=directory, env=env,
                                      stdout=out, stderr=err)
            try:
                deadline = monotonic() + 10
                while not (banner := stdout.read_bytes()).endswith(b"\n"):
                    if server.poll() is not None:
                        raise RuntimeError("Api exited before reporting its port")
                    if monotonic() >= deadline:
                        raise RuntimeError("Api did not report its port within 10 seconds")
                    sleep(0.02)
                match = re.fullmatch(rb"Listening on http://127\.0\.0\.1:([1-9]\d{0,4})\r?\n", banner)
                if not match or int(match[1]) > 65535:
                    raise RuntimeError("Invalid Api startup message")
                base = f"http://127.0.0.1:{int(match[1])}"
                for path, payload, status, body in requests:
                    args = [http, base + path]
                    if payload is not None:
                        args.append(payload)
                    reply = subprocess.run(args, cwd=directory, env=env, timeout=15,
                                           capture_output=True, encoding="utf-8")
                    expected = f"HTTP {status}\n{body}\n"
                    expected_exit = 0 if 200 <= status < 300 else 1
                    if reply.returncode != expected_exit or reply.stdout != expected:
                        raise RuntimeError(
                            f"Http {path} payload={payload!r} expected exit={expected_exit}, "
                            f"stdout={expected!r}, got "
                            f"exit={reply.returncode}, stdout={reply.stdout!r}, stderr={reply.stderr!r}"
                        )
                if server.wait(timeout=10) != 0:
                    raise RuntimeError("Api failed after serving its request limit")
            except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
                raise SystemExit(
                    f"Native API verification failed: {error}\nApi exit={server.poll()}, "
                    f"stdout={stdout.read_bytes()!r}, stderr={stderr.read_bytes()!r}"
                ) from error
            finally:
                if server.poll() is None:
                    server.kill()
                    server.wait(timeout=5)
    print("Verified native Api and Http with JSON responses for HTTP 200, 400 and 404.")


def verify_apps(root, run):
    run("test", "examples/Taskbook", expected=(
        "PASS BookTests.TestArchivePreservesIdentity\n"
        "PASS BookTests.TestReplay\n"
        "PASS BookTests.TestTruncatedRecord\n"
        "PASS BookTests.TestRejectedChange\n"
    ))
    run("build", "examples/Taskbook", "--release")
    run("build", "examples/Http", "--release")
    run("run", "examples/Probe", "--release", expected="HTTP 200 x 3\nHTTP 404 x 2\nHTTP 503 x 2\n")
    run("build", "examples/Api", "--release")
    suffix = ".exe" if os.name == "nt" else ""
    book = root / "examples/Taskbook/bin/Release" / ("taskbook" + suffix)
    http = root / "examples/Http/bin/Release" / ("Http" + suffix)
    probe = root / "examples/Probe/bin/Release" / ("Probe" + suffix)
    api = root / "examples/Api/bin/Release" / ("Api" + suffix)
    env = dict(os.environ, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
    verify_api(api, http, env)
    with TemporaryDirectory(prefix="Taskbook data ") as directory, \
            HTTPServer(("127.0.0.1", 0), Receiver) as server:
        def check(program, *args, expected):
            result = subprocess.run([program, *args], cwd=directory, capture_output=True,
                                    encoding="utf-8", env=env, timeout=30, check=True)
            if result.stdout != expected:
                raise SystemExit(f"Unexpected output from {program.name}: {result.stdout!r}")

        server.posts = []
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            base = f"http://127.0.0.1:{server.server_port}"
            payload = '{"note":"caf\u00e9 \U0001f680"}'
            batch = subprocess.run(
                [probe, base, base + "/missing", base + "/ok"],
                env=dict(env, CSXX_WORKERS="1", CSXX_GC_STRESS="1"),
                cwd=directory, capture_output=True, encoding="utf-8", timeout=20,
            )
            if batch.returncode != 1 or batch.stdout != "HTTP 200 x 2\nHTTP 404 x 1\n2/3 successful\n":
                raise SystemExit(f"Unexpected concurrent Probe result: {batch}")
            check(http, base, expected="HTTP 200\nready\n")
            check(http, base + "/echo", payload, expected=f"HTTP 201\n{payload}\n")

            # Each invocation is a new native process. The receiving server
            # must see the exact counts, never the user's task titles.
            check(book, "add", "Private task", expected="#1 [ ] Private task\n")
            check(book, "done", "1", expected="#1 [x] Private task\n")
            check(book, "stats", expected="0 open, 1 done, 0 archived\n")
            journal = Path(directory) / "tasks.taskbook"
            before = journal.read_bytes()
            check(book, "post", base + "/counts", expected="Sent counts (HTTP 201).\n")
            media = "application/json; charset=utf-8"
            if server.posts != [
                ("/echo", media, payload.encode("utf-8")),
                ("/counts", media, b'{"open":0,"done":1,"archived":0}'),
            ] or journal.read_bytes() != before:
                raise SystemExit("Unexpected HTTP request or local journal change")
        finally:
            server.shutdown()
            worker.join()
    print("Verified concurrent Probe, native GET, JSON POST and Taskbook persistence on loopback.")
