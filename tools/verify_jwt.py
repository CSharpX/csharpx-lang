"""Check signed route permissions, counters and fixed-window admission on loopback."""
import argparse
from base64 import urlsafe_b64encode
from contextlib import closing
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
from queue import Queue
import shutil
import ssl
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from time import time

from verify_orders_api import EXE, HOST, ROOT, credentials, tls_env
from verify_store_api import check

HEADER = {"alg": "RS256", "typ": "JWT"}


def b64(data):
    return urlsafe_b64encode(data).rstrip(b"=")


def encode(data):
    if isinstance(data, bytes):
        return data
    return json.dumps(data, separators=(",", ":")).encode()


def signer(work):
    """Return a fresh verification key and an RS256 signing function for local tests."""
    private, public = work / "sign.pem", work / "public.pem"

    def openssl(*args, data=None):
        return subprocess.run(["openssl", *args], input=data, cwd=work, timeout=30,
                              capture_output=True, check=True).stdout

    openssl("genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-out", private)
    private.chmod(0o600)
    openssl("pkey", "-in", private, "-pubout", "-out", public)
    def sign(payload, fields=HEADER):
        data = b64(encode(fields)) + b"." + b64(encode(payload))
        signature = openssl("dgst", "-sha256", "-sign", private, data=data)
        return (data + b"." + b64(signature)).decode("ascii")

    return public, sign


def fixtures(work, opaque):
    public, sign = signer(work)
    other = work / "other"
    other.mkdir()
    other_public, other_sign = signer(other)
    now = int(time())
    claims = {"iss": "https://issuer.example", "aud": "sample-api", "sub": "client-7",
              "exp": now + 600, "iat": now, "nbf": now - 1, "scope": "notes.read notes.write"}
    def signed(payload=claims, fields=HEADER):
        return sign(payload, fields).encode("ascii")

    valid = signed()
    minimal = signed({k: claims[k] for k in ("iss", "aud", "sub", "exp")})
    wrong = other_sign(claims).encode("ascii")
    samples = [valid, minimal, opaque.read_bytes().strip(), wrong,
               valid + b"=", valid + b".extra", valid[:-1], b"bad.header.signature",
               signed(b"[]"), signed(b"\xff"), signed(b"{}"), signed(b"{"),
               signed(encode(claims)[:-1] + b',"\\u0073ub":"client-7"}'),
               signed(fields=b'{"alg":"RS256","alg":"RS256","typ":"JWT"}'),
               signed(fields=dict(HEADER, alg="none")), signed(fields=dict(HEADER, alg="HS256")),
               signed(fields=dict(HEADER, typ="other")), signed(fields=dict(HEADER, crit=[]))]
    for name in ("iss", "aud", "sub", "exp"):
        samples.append(signed({k: v for k, v in claims.items() if k != name}))
    for edits in [{"exp": now}, {"exp": str(now + 600)}, {"exp": now + 0.5},
                  {"exp": 2 ** 65}, {"nbf": now + 600}, {"iat": now + 600}, {"iat": -1},
                  {"iss": "other"}, {"aud": "other"}, {"aud": ["sample-api"]},
                  {"sub": ""}, {"sub": "line\nbreak"}, {"scope": None}, {"scope": []}, {"scope": ""},
                  {"scope": "notes.read  write"}, {"scope": "x" * 65}, {"other": 1}]:
        samples.append(signed(dict(claims, **edits)))
    path = work / "samples"
    path.write_bytes(b"\n".join(samples))
    path.chmod(0o600)
    return public, other_public, path, valid.decode(), minimal.decode(), wrong.decode()


def exercise(proc, cert, valid, minimal, wrong):
    output = Queue()
    Thread(target=lambda: output.put(proc.stdout.readline()), daemon=True).start()
    port = int(output.get(timeout=30))
    cases = [
        ("GET", "/unknown", None, 401), ("GET", "/who", wrong, 401),
        ("GET", "/who", minimal, 200), ("GET", "/notes", minimal, 403),
        ("GET", "/notes", valid, 200), ("PUT", "/notes/7", valid, 200),
        ("DELETE", "/notes/7", valid, 403), ("POST", "/notes", valid, 429),
    ]
    events = []
    context = ssl.create_default_context(cafile=str(cert))
    with closing(HTTPSConnection(HOST, port, context=context, timeout=15)) as client:
        client.connect()
        peer = client.sock
        for i, (verb, path, token, status) in enumerate(cases, 1):
            headers = {"Authorization": "Bearer " + token} if token else {}
            client.request(verb, path, headers=headers)
            response = client.getresponse()
            check(response.status, status)
            check(response.getheader("WWW-Authenticate"), "Bearer" if status == 401 else None)
            error = {401: "unauthorized", 403: "forbidden", 429: "too many requests"}.get(status)
            check(json.loads(response.read()), {"error": error} if error else {})
            if i < len(cases):
                check(client.sock is peer, True)
            events.append({"event": "http.response", "id": i, "method": verb, "status": status})
    check(proc.wait(timeout=15), 0)
    check([json.loads(line) for line in proc.stderr], events)


def verify(compiler):
    with TemporaryDirectory(prefix="CSharpX JWT ") as folder:
        work = Path(folder)
        shutil.copytree(ROOT / "examples/CSharpX.Routing", work / "CSharpX.Routing",
                        ignore=shutil.ignore_patterns("obj", "bin"))
        app = work / "Probe"
        app.mkdir()
        shutil.copyfile(ROOT / "tests/native/jwt.csxx", app / "Program.csxx")
        (app / "Probe.csxxproj").write_text(
            '<Project Sdk="CSharpX.Sdk"><ItemGroup><ProjectReference '
            'Include="../CSharpX.Routing/CSharpX.Routing.csxxproj" /></ItemGroup></Project>')
        subprocess.run([compiler.resolve(), "build", app, "--release", "--no-cache"],
                       cwd=work, check=True, timeout=150)
        exe = app / "bin/Release" / ("Probe" + EXE)
        cert, key, opaque = credentials(work)
        public, other, path, valid, minimal, wrong = fixtures(work, opaque)
        env = tls_env(dict(os.environ, CSXX_WORKERS="1", CSXX_GC_STRESS="1", CSXX_GC_STATS="0"))
        with subprocess.Popen([exe, public, path, cert, key, other], cwd=work, env=env,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            try:
                exercise(proc, cert, valid, minimal, wrong)
            except Exception as exc:
                raise RuntimeError(f"JWT service failed (exit={proc.poll()})") from exc
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=10)
    print("Verified RS256 signatures, claims, scopes, HTTPS admission, counters and redacted logs.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    verify(parser.parse_args().compiler)
