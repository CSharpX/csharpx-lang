"""Exercise the SDK's native applications without a public network service."""

import os
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread


class Receiver(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.reply(200, b"ready")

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


def verify_apps(root, run):
    run("test", "examples/Taskbook", expected=(
        "PASS BookTests.TestArchivePreservesIdentity\n"
        "PASS BookTests.TestReplay\n"
        "PASS BookTests.TestTruncatedRecord\n"
        "PASS BookTests.TestRejectedChange\n"
    ))
    run("build", "examples/Taskbook", "--release")
    run("build", "examples/Http", "--release")
    suffix = ".exe" if os.name == "nt" else ""
    book = root / "examples/Taskbook/bin/Release" / ("taskbook" + suffix)
    http = root / "examples/Http/bin/Release" / ("Http" + suffix)
    env = dict(os.environ, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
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
    print("Verified native GET, JSON POST and Taskbook persistence on loopback.")
