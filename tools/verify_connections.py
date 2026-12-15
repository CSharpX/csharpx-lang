"""Exercise StoreApi at a selected connection count without one client thread per socket."""

import argparse
from contextlib import ExitStack, closing
from http.client import HTTPResponse
import json
from pathlib import Path
from tempfile import TemporaryDirectory

from verify_store_api import check, client, request, serve


def exercise(exe, count, rounds, workers, stress):
    # All submissions in a wave precede all response reads. Against a single
    # live process, verify two independent limits: idle peers and active reads.
    slow_count = count - 1
    budget = rounds * count + slow_count + 2
    with TemporaryDirectory(prefix="CSharpX pool ") as tmp, \
            serve(exe, Path(tmp, "pool.db"), budget, count, workers, stress) as port, \
            ExitStack() as stack:
        peers = [stack.enter_context(closing(client(port))) for _ in range(count)]
        for conn in peers:
            conn.connect()
        sockets = [conn.sock for conn in peers]
        for turn in range(rounds):
            for conn in peers[::1 if turn % 2 == 0 else -1]:
                conn.request("GET", "/health")
            for conn, original in zip(peers, sockets):
                reply = conn.getresponse()
                check(reply.status, 200)
                check(json.loads(reply.read()), {"ok": True})
                check(reply.getheader("Connection"), "keep-alive")
                if conn.sock is not original:
                    raise RuntimeError("Unexpected reconnect")

        # Every slot in the idle pool is occupied. A fresh request can still
        # use an active slot. This reply should explicitly decline reuse.
        with closing(client(port)) as probe:
            check(request(probe, "GET", "/health"), {"ok": True})
            check(probe.sock, None)

        # Ensure each of N-1 uploads consumes an active slot before allowing
        # the last peer to complete work. No sender has provided a body yet.
        for sock in sockets[:-1]:
            sock.sendall(b"PUT /notes/1 HTTP/1.1\r\nHost: localhost\r\n"
                         b"Content-Length: 1\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n")
        for sock in sockets[:-1]:
            with sock.makefile("rb") as reader:
                check(reader.read(25), b"HTTP/1.1 100 Continue\r\n\r\n")
        check(request(peers[-1], "GET", "/health"), {"ok": True})
        for sock in sockets[:-1]:
            sock.sendall(b"{")
        for sock in sockets[:-1]:
            with HTTPResponse(sock) as reply:
                reply.begin()
                check(reply.status, 400)
                if not json.loads(reply.read()).get("error"):
                    raise RuntimeError("Missing JSON error")

    return dict(slots=count, workers=workers, stress=stress, requests=budget, waves=rounds,
                reused_connections=count, concurrent_partial_uploads=slow_count)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--slots", type=int, default=128)
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--stress", action="store_true")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if not 2 <= args.slots <= 1024 or not 2 <= args.rounds <= 100 or not 1 <= args.workers <= 128:
        parser.error("use 2..1024 slots, 2..100 rounds, and 1..128 workers")
    result = exercise(args.executable.resolve(), args.slots, args.rounds, args.workers, args.stress)
    print(json.dumps(result))
    if args.output:
        args.output.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
