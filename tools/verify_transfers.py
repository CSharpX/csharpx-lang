"""Check every byte of large streaming and buffered requests with a packaged SDK."""

import argparse
from http.client import HTTPResponse
import os
from pathlib import Path
import shutil
import socket
import subprocess
from tempfile import TemporaryDirectory
from time import monotonic, sleep

from sdk_artifacts import ROOT, digest, require, write_json
from verify_capacity_api import verify_capacity_api

MIB = 1024 * 1024
FIXTURE = ROOT / "tests/native/large_http.csxx"


def chunked(port, parts, expected):
    with socket.create_connection(("127.0.0.1", port), timeout=35) as sock:
        sock.sendall(b"POST /chunked HTTP/1.1\r\nHost: 127.0.0.1\r\n"
                     b"Transfer-Encoding: Chunked\r\nConnection: close\r\n\r\n")
        for i, data in enumerate(parts):
            length = f"{len(data):X};ext=alpha" if not i else f"{len(data):x}"
            sock.sendall(length.encode() + b"\r\n" + data + b"\r\n")
        sock.sendall(b"0\r\nX-Checksum: ok\r\n\r\n")
        with HTTPResponse(sock) as reply:
            reply.begin()
            require(reply.status == 200 and reply.read() == expected, "Chunked request failed")


def compile_app(compiler, work, target):
    binary = subprocess.check_output([compiler, "build", target, "--release", "--print-path"],
                                     cwd=work, text=True, timeout=150).strip()
    return Path(binary)


def streaming(binary, work, asset, stress):
    env = dict(os.environ, CSXX_GC_STRESS=str(int(stress)), CSXX_GC_STATS="0",
               CSXX_WORKERS="4" if stress else "1", NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
    out, err = work / "stdout", work / "stderr"
    with out.open("wb") as stdout, err.open("wb") as stderr:
        child = subprocess.Popen([binary, asset], cwd=work, env=env, stdout=stdout, stderr=stderr)
        try:
            deadline = monotonic() + 90
            while not (line := out.read_bytes()).endswith(b"\n"):
                if child.poll() is not None or monotonic() >= deadline:
                    raise RuntimeError(f"No listener port, exit={child.poll()} {err.read_bytes()!r}")
                sleep(0.01)
            port = int(line)
            require(0 < port < 65536, "Invalid listener port")
            chunked(port, [b"\xab" * 65536] * 160 + [b"\xab" * 7], b"chunked-len=10485767")
            chunked(port, [b"hello ", b"chunked ", b"world!"], b"sync-ok:hello chunked world!")
            status = child.wait(timeout=40)
            require(status == 0 and not err.read_bytes()
                    and out.read_bytes().splitlines() == [line.strip(), b"ALL_OK"],
                    f"Streaming exit {status}, {out.read_bytes()!r}, {err.read_bytes()!r}")
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=10)


def verify(compiler, examples, report):
    with TemporaryDirectory(prefix="cx-http-") as folder:
        work = Path(folder).resolve()
        asset = work / "asset.bin"
        length = 18 * MIB + 321
        block = bytes((i * 131 + 17) & 255 for i in range(256))
        asset.write_bytes(block * (length // 256) + block[:length % 256])
        shutil.copy2(FIXTURE, work / "LargeHttp.csxx")
        shutil.copytree(examples / "CapacityApi", work / "CapacityApi", ignore=shutil.ignore_patterns("bin", "obj"))
        binary = compile_app(compiler, work, "LargeHttp.csxx")
        for stress in (False, True):
            streaming(binary, work, asset, stress)
            print(f"Verified large transfers, stress={stress}", flush=True)
        capacity = compile_app(compiler, work, "CapacityApi")
        verify_capacity_api(capacity)
        write_json(report, dict(schema=1, compiler_sha256=digest(compiler), fixture_sha256=digest(FIXTURE),
                                streaming_sha256=digest(binary), capacity_sha256=digest(capacity),
                                modes=["normal", "stress"], buffered_bytes=12 * MIB + 19,
                                chunked_upload_bytes=10 * MIB + 7, chunked_download_bytes=20 * MIB,
                                file_bytes=length, disconnects=16, overload_slots=[1, 2, 4, 8, 16],
                                recovered=True, verified=True))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--examples", type=Path, default=ROOT / "examples")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.output.exists():
        parser.error("Use a new report path")
    verify(args.compiler.resolve(), args.examples.resolve(), args.output)
