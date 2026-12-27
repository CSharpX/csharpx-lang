"""Run native release checks directly from a trusted host SDK ZIP, without installing it."""

import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import platform
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import monotonic

from release_evidence import validate_native, validate_recipe
from sdk_artifacts import ROOT, clean_env, digest, host, require, unpack_sdk, write_json

CHECKS = ("http", "tasks", "backend", "orders")


def now():
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


def machine():
    result = dict(host=host(), platform=platform.platform(), python=platform.python_version(),
                  architecture=platform.machine(), os=platform.system(), os_version=platform.release())
    if sys.platform == "linux":
        fields = {}
        for line in Path("/etc/os-release").read_text(encoding="utf-8").splitlines():
            name, _, value = line.partition("=")
            if name in ("ID", "VERSION_ID"):
                fields[name] = value.strip('"')
        result["distribution"] = fields
    return result


def checkout(root=ROOT):
    def git(*argv):
        return subprocess.check_output(["git", "-C", root, *argv], text=True, timeout=20,
                                       stderr=subprocess.DEVNULL).strip()
    try:
        # An archive extracted under another checkout, especially under its
        # ignored target directory, must not inherit the parent's commit.
        if Path(git("rev-parse", "--show-toplevel")).samefile(root):
            return {"revision": git("rev-parse", "HEAD"),
                    "dirty": bool(git("status", "--porcelain", "--untracked-files=normal"))}
    except (OSError, subprocess.CalledProcessError):
        pass
    return {"revision": None, "dirty": None}


def command(name, sdk, args):
    out = args.out
    tools, benches = ROOT / "tools", ROOT / "benchmarks"
    compiler = ["--compiler", sdk.compiler]
    examples = ["--examples", sdk.root / "examples"]
    seconds = str(args.seconds)
    if name == "tasks":
        return [tools / "verify_soak.py", *compiler, "--seconds", seconds,
                "--output", out / "tasks.json"]
    if name == "backend":
        return [benches / "backend_soak.py", *compiler, *examples, "--seconds", seconds,
                "--summary", "--sqlite-tail", "--max-wal-mib", "32", "--deadline-seconds",
                str(300 + 4 * args.seconds), "--progress", out / "backend-status.json",
                "--output", out / "backend.json"]
    if name == "orders":
        return [benches / "orders_soak.py", *compiler, *examples, "--seconds", str(args.orders_seconds),
                "--out", out / "orders"]
    if name == "http":
        return [tools / "verify_transfers.py", *compiler, *examples, "--output", out / "http.json"]
    raise ValueError(f"Unknown check {name}")


def check(name, args, sdk, env, root):
    argv = command(name, sdk, args)
    print(f"Starting {name} with {sdk.version} on {host()}", flush=True)
    started = monotonic()
    driver = digest(argv[0])
    subprocess.run([sys.executable, "-u", "-B", *argv], cwd=root, env=env, check=True)
    duration = monotonic() - started
    require(driver == digest(argv[0]), f"Driver changed during {name}")
    path = "orders/status.json" if name == "orders" else f"{name}.json"
    data = json.loads((args.out / path).read_bytes())
    require(data["verified"] is True and data["compiler_sha256"] == digest(sdk.compiler),
            f"Invalid {name} report or compiler mismatch")
    paths = [path]
    if name == "orders":
        paths.extend(["orders/gc.json", "orders/samples.json"])
    if name == "backend":
        paths.append("backend-status.json")
    # Keep commands reproducible without publishing private temporary directories.
    display = [str(a).replace(str(sdk.root), "$SDK").replace(str(args.out), "$OUT")
               .replace(str(ROOT), "$CHECKOUT") for a in argv]
    return dict(driver_sha256=driver, arguments=display, seconds=duration,
                files={p: digest(args.out / p) for p in paths})


def qualify(args):
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=False)
    path = args.out / "report.json"
    selected = [args.only] if args.only else list(CHECKS)
    source = checkout()
    report = dict(schema=1, started_utc=now(), verified=False, state="running", checks={},
                  selected=selected, seconds=args.seconds, orders_seconds=args.orders_seconds,
                  runner_sha256=digest(Path(__file__)), **machine(), **source)
    write_json(path, report)
    try:
        with TemporaryDirectory(prefix="cx-qa-") as temp:
            root = Path(temp).resolve()
            sdk = unpack_sdk(args.archive, root / "sdk")
            env = clean_env(root / "home")
            version = subprocess.check_output(["clang", "--version"], env=env, text=True,
                                              timeout=15).splitlines()[0]
            report.update(sdk=sdk.identity(), clang=version)
            for name in selected:
                report["phase"] = name
                write_json(path, report)
                report["checks"][name] = check(name, args, sdk, env, root)
            require(sdk.identity() == report["sdk"], "SDK changed during testing")
        report.update(verified=True, state="verified", phase="complete", finished_utc=now())
        report["measurements"] = validate_native(args.out, report, report["sdk"])
        validate_recipe(report, report["measurements"])
        if source["dirty"] is False:
            require(checkout() == source, "Checkout changed while running native checks")
        write_json(path, report)
        print(f"Verified {', '.join(selected)}. Evidence in {path}", flush=True)
    except BaseException as error:
        report.update(state="failed", verified=False, error=type(error).__name__, finished_utc=now())
        write_json(path, report)
        raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="Trusted ZIP for this native host")
    parser.add_argument("--out", required=True, type=Path, help="A new report directory")
    parser.add_argument("--only", choices=CHECKS, help="Run one suite in isolation")
    parser.add_argument("--seconds", type=int, default=10, help="Minimum per task and StoreApi GC mode")
    parser.add_argument("--orders-seconds", type=int, default=8, help="One OrdersApi wave per second")
    args = parser.parse_args()
    if not 4 <= args.seconds <= 86400 or not 4 <= args.orders_seconds <= 86400:
        parser.error("Use 4..86400 seconds")
    qualify(args)
