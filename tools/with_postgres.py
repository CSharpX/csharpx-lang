"""Run a verifier against its own temporary, password-protected PostgreSQL cluster."""
import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory

EXE = ".exe" if os.name == "nt" else ""


def programs(directory):
    if directory:
        candidates = [Path(directory)]
    else:
        candidates = [Path(os.environ["PGBIN"])] if os.environ.get("PGBIN") else []
        if shutil.which("initdb"):
            candidates.append(Path(shutil.which("initdb")).parent)
        if os.name == "nt":
            candidates += sorted((Path(os.environ["ProgramFiles"]) / "PostgreSQL").glob("*/bin"), reverse=True)
        elif sys.platform == "darwin":
            for prefix in ("/opt/homebrew/opt", "/usr/local/opt"):
                candidates += sorted(Path(prefix).glob("postgresql*/bin"), reverse=True)
        else:
            candidates += sorted(Path("/usr/lib/postgresql").glob("*/bin"), reverse=True)
    for candidate in candidates:
        if all((candidate / (tool + EXE)).is_file() for tool in ["initdb", "pg_ctl", "postgres", "psql"]):
            return candidate.resolve()
    raise RuntimeError("PostgreSQL server tools missing. Specify --bindir or set PGBIN.")


def libpq(bindir):
    if os.name == "nt":
        options = [bindir / "libpq.dll"]
    else:
        library = "libpq.5.dylib" if sys.platform == "darwin" else "libpq.so.5"
        options = [bindir.parent / "lib" / library]
        if sys.platform == "darwin":
            options.extend(bindir.parent.glob("lib/postgresql*/libpq.5.dylib"))
        config = bindir / "pg_config"
        if config.is_file():
            options.append(Path(subprocess.check_output([config, "--libdir"], text=True).strip()) / library)
    return next((str(path.resolve()) for path in options if path.is_file()), None)


@contextmanager
def cluster(bindir=None):
    pg = programs(bindir)
    # Do not inherit any host, role, service or password configuration.
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("PG")}
    env["PATH"] = str(pg) + os.pathsep + env["PATH"]
    library = libpq(pg)
    if library:
        env["CSXX_LIBPQ"] = library
    with TemporaryDirectory(prefix="csxx-postgres-") as name:
        base = Path(name).resolve()
        data, log, password = base / "data", base / "server.log", base / "init.pw"
        secret = secrets.token_hex(32)
        password.write_text(secret + "\n", encoding="ascii")
        password.chmod(0o600)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = str(sock.getsockname()[1])
        subprocess.run([pg / ("initdb" + EXE), "-D", data, "--encoding=UTF8", "--locale=C",
                        "--username=csxx", "--auth=scram-sha-256", "--pwfile", password, "--no-sync"],
                       env=env, check=True, timeout=90, stdout=subprocess.DEVNULL)
        password.unlink()
        with (data / "postgresql.conf").open("a", encoding="ascii") as config:
            config.write(f"\nlisten_addresses = '127.0.0.1'\nport = {port}\n"
                         "unix_socket_directories = ''\nmax_connections = 48\n"
                         "shared_buffers = '16MB'\nlog_min_error_statement = panic\n")
        ctl = [pg / ("pg_ctl" + EXE), "-D", data, "-w", "-t", "60"]
        try:
            subprocess.run([*ctl, "-l", log, "start"], env=env, check=True, timeout=80,
                           stdout=subprocess.DEVNULL)
            access = base / "pgpass"
            access.write_text(f"127.0.0.1:{port}:postgres:csxx:{secret}\n", encoding="ascii")
            access.chmod(0o600)
            client = dict(env, PGHOST="127.0.0.1", PGPORT=port, PGUSER="csxx", PGDATABASE="postgres",
                          PGPASSFILE=str(access), PGCONNECT_TIMEOUT="5", PGSSLMODE="disable")
            version = subprocess.check_output([pg / ("psql" + EXE), "-X", "-w", "-Atc", "SHOW server_version"],
                                              env=client, timeout=20, text=True).strip()
            print(f"Using disposable PostgreSQL {version} on IPv4 loopback.", flush=True)
            yield client
        finally:
            if (data / "postmaster.pid").exists():
                subprocess.run([*ctl, "-m", "fast", "stop"], env=env, check=True,
                               timeout=80, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bindir", type=Path)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        parser.error("Specify a test command after --")
    with cluster(args.bindir) as child:
        subprocess.run(command, env=child, check=True)
