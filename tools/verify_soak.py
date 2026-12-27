"""Run one continuous process per GC mode with deterministic progress checks."""

import argparse
from collections import deque
import os
from pathlib import Path
from queue import Empty, Queue
import re
from shutil import copyfile
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory, TemporaryFile
from threading import Thread
from time import monotonic

ROOT = Path(__file__).resolve().parents[1]
EXE = ".exe" if os.name == "nt" else ""
MIB = 1024 * 1024
STATS = re.compile(r"CSharpX GC: collections=(\d+) reclaimed_bytes=(\d+) "
                   r"peak_bytes=(\d+) heap_bytes=(\d+)")


def windows_rss(pid):
    """Read the native 64-bit process working set from PSAPI."""
    from ctypes import (Structure, WinDLL, WinError, byref, c_size_t, c_void_p,
                        get_last_error, sizeof)
    from ctypes.wintypes import DWORD

    class ProcessMemoryCounters(Structure):
        _fields_ = [("cb", DWORD), ("faults", DWORD), ("peak", c_size_t),
                    ("working_set", c_size_t), ("remaining", c_size_t * 6)]

    kernel = WinDLL("kernel32", use_last_error=True)
    psapi = WinDLL("psapi", use_last_error=True)
    kernel.OpenProcess.restype = c_void_p
    # PROCESS_QUERY_INFORMATION | PROCESS_VM_READ
    handle = kernel.OpenProcess(0x0410, False, pid)
    if not handle:
        raise WinError(get_last_error())
    try:
        counters = ProcessMemoryCounters()
        counters.cb = sizeof(counters)
        if not psapi.GetProcessMemoryInfo(c_void_p(handle), byref(counters), counters.cb):
            raise WinError(get_last_error())
        return counters.working_set
    finally:
        kernel.CloseHandle(c_void_p(handle))


def resident_bytes(pid):
    if os.name == "nt":
        return windows_rss(pid)
    if sys.platform == "darwin":
        kb = subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)], timeout=5)
        return int(kb) * 1024
    status = Path(f"/proc/{pid}/status").read_text()
    for line in status.splitlines():
        if line.startswith("VmRSS:"):
            return int(line.split()[1]) * 1024
    raise RuntimeError("Process RSS unavailable")


def read_lines(stream, replies):
    for line in stream:
        replies.put(line.rstrip(b"\r\n"))
    replies.put(None)


def checksum(seed):
    # Independent reference for four rounds and sixteen workers per round.
    unique = set([1, 2, 2, 5, 8, 5, 13, 13])
    return sum(sum(unique) + len(unique) * ((seed + index + slot) % 31)
               for index in range(4) for slot in range(16))


def exercise(child, args, label):
    replies = Queue()
    Thread(target=read_lines, args=(child.stdout, replies), daemon=True).start()
    windows = 0
    recent = deque(maxlen=3)
    baseline = None
    peak = growth = samples = 0
    start = sample_at = monotonic()
    log_at = start + 30
    while monotonic() - start < args.seconds:
        seed = windows % 31
        child.stdin.write(f"{seed}\n".encode())
        child.stdin.flush()
        reply = replies.get(timeout=args.timeout)
        expected = f"{seed} {checksum(seed)}".encode()
        if reply != expected:
            raise RuntimeError(f"window {windows} expected {expected!r}, got {reply!r}")
        windows += 1
        now = monotonic()
        if now >= sample_at:
            rss = resident_bytes(child.pid)
            samples += 1
            peak = max(peak, rss)
            if not 0 < rss <= args.max_rss_mib * MIB:
                raise RuntimeError(f"RSS outside budget at window {windows}: {rss} bytes")
            recent.append(rss)
            if len(recent) == recent.maxlen:
                if baseline is None:
                    baseline = median(recent)
                growth = max(growth, median(recent) - baseline)
                if growth > args.max_growth_mib * MIB:
                    raise RuntimeError(f"RSS grew by {growth} bytes at window {windows}")
            sample_at = now + min(1, args.seconds / 8)
        if now >= log_at:
            print(f"{label} elapsed={now - start:.1f}s windows={windows} "
                  f"rss={rss / MIB:.2f} MiB", flush=True)
            log_at = now + 30

    elapsed = monotonic() - start
    child.stdin.close()
    if child.wait(timeout=args.timeout) or replies.get(timeout=args.timeout) is not None:
        raise RuntimeError("Unexpected exit code or trailing output")
    if baseline is None:
        raise RuntimeError("Insufficient RSS samples. Increase --seconds")
    return dict(seconds=elapsed, windows=windows, rounds=4 * windows, samples=samples,
                peak_bytes=peak, growth_bytes=growth, baseline_bytes=baseline)


def run(binary, args, workers, stress):
    env = dict(os.environ, CSXX_WORKERS=str(workers), CSXX_GC_STRESS=str(stress),
               CSXX_GC_STATS="1")
    # Capacity rejection has its own regressions. Exercise normal admission
    # even if the caller just ran a test with intentionally tiny limits.
    env.pop("CSXX_MAX_JOBS", None)
    env["CSXX_FILE_WORKERS"] = "1"
    env.pop("CSXX_QUEUE_TIMEOUT_MS", None)
    label = f"workers={workers} stress={stress}"
    print(f"Starting {label}", flush=True)
    with TemporaryFile() as err, subprocess.Popen(
        [binary], cwd=binary.parent, env=env, stdin=subprocess.PIPE,
        stdout=subprocess.PIPE, stderr=err,
    ) as child:
        try:
            summary = exercise(child, args, label)
        except BaseException as error:
            if child.poll() is None:
                child.kill()
            child.wait(timeout=args.timeout)
            err.seek(0)
            print(err.read(4096).decode(errors="replace"), file=sys.stderr)
            if isinstance(error, (Empty, subprocess.TimeoutExpired)):
                raise SystemExit(f"{label} stalled for {args.timeout}s") from error
            raise
        err.seek(0)
        output = err.read().decode().strip()
        stats = STATS.fullmatch(output)
        if not stats or not int(stats[1]) or not int(stats[2]):
            raise SystemExit(f"{label} missing GC activity or unexpected stderr: {output!r}")
        summary.update(workers=workers, stress=bool(stress), main_collections=int(stats[1]),
                       reclaimed_bytes=int(stats[2]), heap_peak_bytes=int(stats[3]),
                       heap_final_bytes=int(stats[4]))
        print(f"Passed {label} elapsed={summary['seconds']:.1f}s windows={summary['windows']} "
              f"rounds={summary['rounds']} peak_sample={summary['peak_bytes'] / MIB:.2f} MiB "
              f"growth={summary['growth_bytes'] / MIB:.2f} MiB main_collections={stats[1]}", flush=True)
        return summary


def main():
    # Frozen StoreApi experiments copy this module for process measurements
    # without the release tooling. Only the standalone runner writes reports.
    from sdk_artifacts import digest, write_json

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=ROOT / "target/debug" / f"csxx{EXE}")
    parser.add_argument("--seconds", type=int, default=5, help="Duration per mode")
    parser.add_argument("--timeout", type=int, default=20, help="Progress and exit timeout")
    parser.add_argument("--normal-workers", type=int, default=1)
    parser.add_argument("--stress-workers", type=int, default=4)
    parser.add_argument("--max-rss-mib", type=int, default=256)
    parser.add_argument("--max-growth-mib", type=int, default=32)
    parser.add_argument("--output", type=Path, help="Write progress and final results at a fresh path")
    args = parser.parse_args()
    if args.output and args.output.exists():
        parser.error("Use a new report path")
    if min(args.seconds, args.timeout, args.max_rss_mib, args.max_growth_mib) <= 0:
        parser.error("Duration, timeout and memory limits must be positive")
    if any(not 1 <= count <= 128 for count in (args.normal_workers, args.stress_workers)):
        parser.error("Worker counts must be in 1..128")

    with TemporaryDirectory(prefix="csxx-soak-") as directory:
        root = Path(directory)
        copyfile(ROOT / "tests/native/soak.csxx", root / "Soak.csxx")
        subprocess.run([args.compiler.resolve(), "build", "Soak.csxx", "--release"],
                       cwd=root, timeout=120, check=True)
        binary = root / "bin/Release" / f"Soak{EXE}"
        report = dict(schema=1, verified=False, compiler_sha256=digest(args.compiler),
                      source_sha256=digest(root / "Soak.csxx"), binary_sha256=digest(binary),
                      seconds=args.seconds, max_rss_mib=args.max_rss_mib,
                      max_growth_mib=args.max_growth_mib, runs=[])
        for workers, stress in ((args.normal_workers, 0), (args.stress_workers, 1)):
            if args.output:
                write_json(args.output, report)
            report["runs"].append(run(binary, args, workers, stress))
        report["verified"] = True
        if args.output:
            write_json(args.output, report)


if __name__ == "__main__":
    main()
