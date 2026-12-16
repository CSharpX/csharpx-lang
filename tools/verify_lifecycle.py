"""Verify certificate replacement and graceful draining using two local identities."""
import argparse
from contextlib import closing
from http.client import HTTPSConnection
import os
from pathlib import Path
from queue import Queue
import shutil
import ssl
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread

from verify_orders_api import EXE, HOST, ROOT, credentials, tls_env
from verify_store_api import check


def exercise(exe, first, second, workers, stress):
    env = tls_env(dict(os.environ, CSXX_WORKERS=str(workers), CSXX_GC_STRESS=str(stress),
                       CSXX_GC_STATS="0"))
    with subprocess.Popen([exe, *first[:2], *second[:2]], env=env, cwd=exe.parent,
                          text=True, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as proc:
        messages = Queue()

        def drain():
            for line in proc.stdout:
                messages.put(line.strip())
            messages.put(None)

        reader = Thread(target=drain, daemon=True)
        reader.start()
        try:
            port = int(messages.get(timeout=20))

            def connect(files):
                context = ssl.create_default_context(cafile=str(files[0]))
                peer = HTTPSConnection(HOST, port, context=context, timeout=10)
                peer.connect()
                cert = ssl.PEM_cert_to_DER_cert(files[0].read_text(encoding="ascii"))
                check(peer.sock.getpeercert(binary_form=True) == cert, True)
                return closing(peer)

            def exchange(client, body, header="keep-alive"):
                client.request("GET", "/")
                with client.getresponse() as response:
                    check(response.status, 200)
                    check(response.getheader("Connection"), header)
                    check(response.read(), body)

            with connect(first) as current:
                old_socket = current.sock
                exchange(current, b"unchanged")
                with connect(first) as rotated:
                    exchange(rotated, b"rotated")
                    with connect(second) as new:
                        exchange(new, b"fresh")
                        check(current.sock is old_socket, True)
                        exchange(current, b"drained", "close")
            check(messages.get(timeout=10), "clean")
            check(proc.wait(timeout=10), 0)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)
            reader.join(timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    args = parser.parse_args()
    with TemporaryDirectory(prefix="CSharpX rotation ") as folder:
        root = Path(folder)
        source = root / "Lifecycle.csxx"
        shutil.copyfile(ROOT / "tests/native/https_lifecycle.csxx", source)
        subprocess.run([args.compiler.resolve(), "build", source, "--release", "--no-cache"],
                       cwd=root, check=True, timeout=150)
        exe = root / "bin/Release" / ("Lifecycle" + EXE)
        (root / "second").mkdir()
        first, second = credentials(root), credentials(root / "second")
        for workers, stress in ((1, 1), (4, 0)):
            exercise(exe, first, second, workers, stress)
    print("Verified invalid bind rejection, atomic certificate reload and graceful drain.")


if __name__ == "__main__":
    main()
