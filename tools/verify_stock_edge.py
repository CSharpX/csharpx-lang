"""One temporary read-only, six-response HTTPS demonstration with TLS terminated at the relay."""
import os, shutil, json, subprocess, ssl, re
from pathlib import Path
from verify_public_orders import exercise,ROOT,check,cluster
from tempfile import TemporaryDirectory
from contextlib import contextmanager
from threading import Thread,Timer
from queue import Queue
from time import monotonic,sleep

@contextmanager
def tunnel(port):
    with TemporaryDirectory(prefix="csxx-origin-") as home:
        # OpenSSH accepts the exact fingerprint as a response to the host
        # key prompt. Pin the public Ed25519 key listed by the provider at
        # https://localhost.run/docs/security. Never use account credentials.
        pin = Path(home) / "confirm-host"
        pin.write_text("""#!/bin/sh
case "$1" in
  *SHA256:pG6qrBxubYfWa1Zadu/V0NUgjEDiBds/7e2xzte/QNM*)
    echo "SHA256:pG6qrBxubYfWa1Zadu/V0NUgjEDiBds/7e2xzte/QNM" ;;
  *) exit 1 ;;
esac
""",encoding="ascii")
        pin.chmod(0o700)
        args=["/usr/bin/ssh","-T","-F","/dev/null","-o","PreferredAuthentications=none",
              "-o","IdentityAgent=none","-o","ForwardAgent=no","-o","ForwardX11=no",
              "-o","UserKnownHostsFile="+home+"/known_hosts","-o","GlobalKnownHostsFile=/dev/null",
              "-o","HostKeyAlgorithms=ssh-ed25519","-o","StrictHostKeyChecking=ask",
              "-o","ExitOnForwardFailure=yes","-o","ConnectTimeout=12","-o","ServerAliveInterval=5",
              "-R",f"80:127.0.0.1:{port}","nokey@localhost.run", "--", "--output", "json"]
        ready=Queue()
        def read_output(stream):
            for line in stream:
                # Read the assigned endpoint from the registration event only.
                try:
                    event = json.loads(line)
                except ValueError:
                    event = None
                if isinstance(event, dict) and event.get("type") == "run.localhost.tunnel.registered":
                    domain = event.get("data", {}).get("address", "")
                    if re.fullmatch(r"[a-z0-9-]{1,63}\.(?:app\.)?lhr\.life", domain):
                        ready.put(domain)
                    else:
                        print("Unexpected public suffix in registration event.", flush=True)
                        ready.put(None)
                for message in ("Host key verification failed", "Permission denied",
                                "Connection timed out", "Connection refused", "Connection closed",
                                "Could not resolve hostname", "forwarding failed"):
                    if message in line: print(message,flush=True)
            ready.put(None)
        with subprocess.Popen(args,cwd=home,env=dict(PATH=os.defpath,HOME=home,SSH_ASKPASS=str(pin),SSH_ASKPASS_REQUIRE="force"),text=True,
                              stdout=subprocess.PIPE,stderr=subprocess.STDOUT,stdin=subprocess.DEVNULL) as proc:
            reader=Thread(target=read_output,args=(proc.stdout,),daemon=True)
            reader.start()
            limit=Timer(100,proc.kill)
            limit.start()
            try:
                host=ready.get(timeout=50)
                if not host: raise RuntimeError("No public hostname assigned")
                print("Public relay assigned to the read-only fixture.")
                sleep(8)
                yield host
            finally:
                limit.cancel()
                limit.join()
                if proc.poll() is None: proc.terminate()
                try: proc.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
                reader.join(timeout=3)
                print("Public relay closed.")

if __name__ == "__main__" and os.environ.get("CSXX_TEMPORARY_STOCK_TRIAL") == "1":
    with TemporaryDirectory(prefix="csxx-stock-") as directory:
        root=Path(directory)
        for name in ("OrdersApi","CSharpX.Routing"):
            shutil.copytree(ROOT/"examples"/name,root/name,ignore=shutil.ignore_patterns("bin","obj"))
        app=root/"OrdersApi"
        shutil.copyfile(ROOT/"tests/native/edge_stock.csxx", app/"Program.csxx")
        subprocess.run([ROOT/"target/release/csxx","build",app,"--release","--no-cache"],cwd=root,timeout=120,check=True)
        exe=app/"bin/Release/OrdersApi"
        with cluster() as env:
            out=root/"out"
            with out.open("wb") as stdout,subprocess.Popen([exe,"6"],cwd=root,env=env,stdin=subprocess.DEVNULL,
                    stderr=subprocess.PIPE,stdout=stdout,text=True) as proc:
                try:
                    until=monotonic()+22
                    while not out.read_bytes().endswith(b"\n"):
                        if proc.poll() is not None or monotonic()>=until: raise RuntimeError("No service")
                        sleep(.03)
                    m=re.fullmatch(r"Listening on http://127\.0\.0\.1:(\d+)",out.read_text().strip())
                    if not m: raise RuntimeError("Missing loopback binding")
                    with tunnel(int(m[1])) as host:
                        exercise(host,443,ssl.create_default_context())
                    _,logs=proc.communicate(timeout=10)
                    check(proc.returncode,0)
                    rows=sorted((json.loads(line) for line in logs.splitlines()),key=lambda r:r["id"])
                    check(rows,[dict(event="http.response",id=i,method="GET",status=200) for i in range(1,7)])
                    print(rows)
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait(timeout=5)
    print("Six 200 responses, clean shutdown and disposal of the PostgreSQL fixture.")
