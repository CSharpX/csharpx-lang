"""Check native heaps, task isolation and listener ownership on Linux and macOS."""

import argparse
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def verify_generated(args, sources, directory, flags, env, name, expected):
    """Exercise LLVM's generated resume functions with the same runtime checks."""
    store = name in ("StoreApi", "InventoryApi")
    fixture = sources.parents[1] / "examples" / name if store else sources / f"{name}.csxx"
    ir = subprocess.check_output([args.compiler, "emit-ir", fixture], timeout=60,
                                 encoding="utf-8")
    if "call i8 @llvm.coro.suspend(" not in ir:
        raise SystemExit("Missing LLVM continuation in generated test")
    if args.sanitize:
        # Clang does not add sanitizer attributes to pre-existing LLVM IR.
        ir = "".join(
            line.replace(" {", f" sanitize_{args.sanitize} {{")
            if line.startswith("define ") else line
            for line in ir.splitlines(keepends=True)
        )
    module = directory / f"{name}.ll"
    module.write_text(ir, encoding="utf-8")
    runtime = directory / "runtime.c"
    # Keep optional transports out of unrelated sanitizer fixtures.
    listener = store or name == "listener_async"
    channels = store or name in ("channels", "ownership", "immutable_graph")
    sqlite = store or name == "sqlite"
    extras = ("#define CSXX_LISTENER 1\n" if listener else "") + (
        "#define CSXX_CHANNELS 1\n" if channels else "")
    if sqlite:
        extras += "#define CSXX_SQLITE 1\n"
    runtime.write_text(extras + """#define CSXX_TASKS 1
#define CSXX_FILES 1
#define CSXX_QUEUE 1
#define CSXX_NATIVE_TRANSFERS 1
#define CSXX_STREAMS 1
#include "csxx.c"
#include "native_mem.c"
#include "transfer.c"
#ifdef CSXX_SQLITE
#include "sqlite.c"
#endif
#include "streams.c"
#ifdef CSXX_LISTENER
#include "tls.c"
#include "listener.c"
#include "jwt.c"
#endif
#include "tasks.c"
#include "groups.c"
#include "files.c"
#include "stream_async.c"
#include "queue.c"
#ifdef CSXX_CHANNELS
#include "channels.c"
#endif
#ifdef CSXX_LISTENER
#include "listener_async.c"
#ifdef CSXX_SQLITE
#include "json.c"
#else
#include "http.c"
#endif
#endif
""", encoding="utf-8")
    libraries = ["-lcurl"] if listener and not store else []
    if sqlite:
        libraries.append("-lsqlite3")
    binary = directory / name
    subprocess.run([os.environ.get("CSXX_CLANG", "clang"), *flags, "-Wno-override-module",
                    "-I", sources.parents[1] / "runtime", module, runtime, *libraries, "-lm", "-o", binary],
                   check=True, timeout=90)
    if name == "InventoryApi":
        from verify_inventory_api import verify_inventory_api
        verify_inventory_api(binary)
        return
    if store:
        from verify_store_api import verify_store_api
        verify_store_api(binary)
        return
    for workers in ("1", "4"):
        cwd = directory / f"{name}-{workers}"
        cwd.mkdir()
        target = dict(env, CSXX_WORKERS=workers, CSXX_GC_STRESS="1",
                      NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
        if name == "task_reuse":
            # Stress disables both free lists. Require evidence of actual reuse
            # and trimming in the instrumented binary with normal collection.
            profile = cwd / "summary.json"
            target.update(CSXX_GC_STRESS="0", CSXX_GC_PROFILE=str(profile),
                          CSXX_GC_PROFILE_MODE="summary", CSXX_GC_REUSE_BYTES="1048576",
                          CSXX_GC_TASK_REUSE_BYTES="65536", CSXX_GC_TRIM_ON_WAIT="1",
                          CSXX_GC_PROCESS_REUSE_BYTES="4096")
        out = subprocess.check_output([binary], cwd=cwd, env=target, timeout=30)
        if out != expected:
            raise SystemExit(f"Unexpected {name} output: {out!r}")
        if name == "task_reuse":
            report = json.loads(profile.read_bytes())
            totals = report["totals"]
            if not (0 < report["max_task_retained_bytes"] <= report["peak_process_retained_bytes"]
                    <= report["process_reuse_limit_bytes"] == 4096
                    and report["final_process_retained_bytes"] == 0
                    and report["process_reuse_denied_bytes"] > 0 and report["trimmed_bytes"] > 0
                    and totals["reused_bytes"] > 0 and totals["retained_bytes"] == 0):
                raise SystemExit(f"Task reuse or trim failed with {workers} workers: {report}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sanitize", choices=["address", "thread"],
                        help="Run AddressSanitizer with UBSan, or run ThreadSanitizer")
    parser.add_argument("--compiler", type=Path,
                        help="Also compile and check the generated LLVM continuations")
    args = parser.parse_args()
    sources = Path(__file__).resolve().parents[1] / "tests" / "native"
    flags = ["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-O1", "-g", "-pthread"]
    if args.sanitize:
        checks = "address,undefined" if args.sanitize == "address" else "thread"
        flags.extend([f"-fsanitize={checks}", "-fno-sanitize-recover=all"])
    env = dict(os.environ, CSXX_GC_STATS="0", CSXX_WORKERS="128",
               CSXX_MAX_JOBS="65536", CSXX_QUEUE_TIMEOUT_MS="5000")
    with TemporaryDirectory(prefix="csxx-tasks-") as directory:
        for name in ("small_heap", "listener", "tasks", "channel_lifetime", "blocking_lifetime", "pooled_io"):
            binary = Path(directory) / name
            source = sources / f"{name}.c"
            subprocess.run([os.environ.get("CSXX_CLANG", "clang"), *flags, source, "-lm", "-o", binary],
                           check=True, timeout=60)
            for stress in ("0", "1"):
                env["CSXX_GC_STRESS"] = stress
                settings = dict(env, CSXX_WORKERS="1") if name == "blocking_lifetime" else env
                out = subprocess.check_output([binary], env=settings, timeout=60)
                expected = b"finished\n" * 8 if name == "tasks" else b""
                if out != expected:
                    raise SystemExit(f"Unexpected {name} output: {out!r}")
        binary = Path(directory) / "tasks"
        for workers in ("1", "4"):
            for stress in ("0", "1"):
                target = dict(env, CSXX_WORKERS=workers, CSXX_GC_STRESS=stress)
                subprocess.run([binary, "continuations"], env=target, timeout=30, check=True)
        for case, reason in [
            ("fatal", "negative sleep duration"),
            ("overlap", "invalid task arguments"),
            ("range", "invalid task arguments"),
            ("forged", "expected a cancellation token"),
            ("timer", "negative sleep duration"),
            ("null", "expected a task"),
            ("workers", "CSXX_WORKERS must be between 1 and 128"),
        ]:
            target = dict(env, CSXX_WORKERS="0") if case == "workers" else env
            command = [binary, "continuations" if case == "workers" else case]
            failed = subprocess.run(command, env=target, capture_output=True, timeout=15)
            expected = f"CSharpX runtime error: {reason}\n".encode()
            if failed.returncode != 1 or failed.stderr != expected:
                raise SystemExit(f"Unexpected worker failure: {failed!r}")
        if args.compiler:
            for name, expected in [
                ("continuations", b"canceled\npreserved\ncomplete\n"),
                ("task_reuse", b"ok\n"),
                ("groups", b"groups OK\n"),
                ("file_async", b"files OK\n"),
                ("streams", b"streams OK\n"),
                ("stream_async", b"transfers OK\n"),
                ("async_disposal", b"saved exits\n"),
                ("queue", b"queues OK\n"),
                ("blocking_queue", b"blocking OK\n"),
                ("listener_async", b"recovered\n"),
                ("channels", b"channels OK\n"),
                ("ownership", b"28:20:48:48\n"),
                ("immutable_graph", b"copied\n"),
                ("sqlite", b"sqlite OK\n"),
                ("StoreApi", None),
                ("InventoryApi", None),
                ("faults", b"recovered\n"),
                ("shared", b"shared\n"),
                ("shared_views", b"42\n"),
            ]:
                verify_generated(args, sources, Path(directory), flags, env, name, expected)
    print("Native heap, listener and task checks passed")


if __name__ == "__main__":
    main()
