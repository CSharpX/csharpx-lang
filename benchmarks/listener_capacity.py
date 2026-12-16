"""Measure scheduled IPv4 loopback HTTP requests to the local CapacityApi example."""

import argparse
import asyncio
from collections import Counter
from contextlib import asynccontextmanager
import errno
import hashlib
import json
from math import ceil
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory, TemporaryFile
from time import perf_counter_ns

import log_ab

SOURCE = Path(__file__).resolve().parents[1] / "examples/CapacityApi"
HOST = "127.0.0.1"
NS = 1_000_000_000
COLUMNS = ["planned_ns", "started_ns", "sent_ns", "completed_ns", "result", "status", "reused"]
RESULTS = ("ok", "unsent", "client_limit", "timeout", "refused", "overload", "transport", "status", "mismatch")


def fixtures(workload, mode):
    """Generate wire requests and exact expected media types and bodies before timing."""
    headers = f" HTTP/1.1\r\nHost: localhost\r\nConnection: {mode}\r\n".encode()
    if workload == "fixed":
        return [(b"GET /fixed" + headers + b"\r\n", b"text/plain", b"ok")]
    if workload == "stop":
        return [(b"POST /stop" + headers + b"Content-Length: 0\r\n\r\n", b"text/plain", b"bye")]
    rows = []
    for i in range(32):
        values = [(i * 1367 + j * 32401) % 1000003 - 500001 for j in range(64)]
        payload = json.dumps(values, separators=(",", ":")).encode()
        expected = f'{{"count":64,"sum":{sum(values)}}}'.encode()
        request = (b"POST /sum" + headers + b"Content-Type: application/json\r\n"
                   + f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload)
        rows.append((request, b"application/json", expected))
    return rows


async def control_server():
    """Independent Python process. Serve precomputed replies with no application work."""
    table = {}
    for mode in ("close", "keep-alive"):
        for workload in ("fixed", "json", "stop"):
            for request, media, body in fixtures(workload, mode):
                reply = (b"HTTP/1.1 200 OK\r\nContent-Type: " + media
                         + f"\r\nContent-Length: {len(body)}\r\nConnection: {mode}\r\n\r\n".encode()
                         + body)
                table[request] = reply, mode, workload
    done = asyncio.Event()

    async def reply(reader, writer):
        try:
            while True:
                head = await reader.readuntil(b"\r\n\r\n")
                length = re.search(rb"Content-Length: (\d+)\r\n", head)
                size = int(length[1]) if length else 0
                if size > 4096:
                    return
                wire = head + await reader.readexactly(size)
                if wire not in table:
                    return
                response, mode, workload = table[wire]
                writer.write(response)
                await writer.drain()
                if workload == "stop":
                    done.set()
                if mode == "close" or workload == "stop":
                    return
        except (OSError, asyncio.IncompleteReadError, asyncio.LimitOverrunError):
            pass
        finally:
            writer.close()

    async with await asyncio.start_server(reply, HOST, 0, backlog=256, limit=4096) as server:
        print(f"Listening on http://{HOST}:{server.sockets[0].getsockname()[1]}", flush=True)
        await done.wait()


async def response(reader, media, expected, mode):
    """Parse only the bounded, length-delimited responses emitted by this fixture."""
    head = await reader.readuntil(b"\r\n\r\n")
    status_line, *headers = head[:-4].split(b"\r\n")
    match = re.fullmatch(rb"HTTP/1\.1 (\d{3}) [^\r\n]*", status_line)
    if not match:
        raise ValueError("Bad status line")
    status = int(match[1])
    fields = {}
    for header in headers:
        name, sep, value = header.partition(b":")
        name = name.lower()
        if not sep or not name or name in fields:
            raise ValueError("Invalid header")
        fields[name] = value.strip()
    length = fields.get(b"content-length", b"")
    if b"transfer-encoding" in fields or not length.isdigit() or int(length) > 4096:
        raise ValueError("Bad framing")
    body = await reader.readexactly(int(length))
    if status == 503:
        media, expected, mode = b"text/plain", b"busy", "close"
    elif status != 200:
        return "status", status
    if (body != expected or fields.get(b"content-type") != media
            or fields.get(b"connection", b"").lower() != mode.encode()):
        return "mismatch", status
    if mode == "close" and await reader.read(1):
        return "mismatch", status
    return ("overload" if status == 503 else "ok"), status


class Clients:
    """One request at a time per socket. Never silently retry a dropped connection."""

    def __init__(self, port, workload, mode):
        self.port = port
        self.mode = mode
        self.cases = fixtures(workload, mode)
        self.idle = []
        self.retired = 0

    async def request(self, row, number, epoch, timeout):
        wire, media, expected = self.cases[number % len(self.cases)]
        writer = None

        async def exchange():
            nonlocal writer
            while self.idle:
                reader, writer = self.idle.pop()
                # A burst can leave sockets idle beyond the server's timeout.
                # Retire known closures before assigning the request. Once
                # assigned, any write/read failure stays a transport failure.
                if reader.at_eof() or reader.exception() is not None or writer.is_closing():
                    writer.close()
                    self.retired += 1
                    writer = None
                    continue
                row[6] = True
                break
            else:
                reader, writer = await asyncio.open_connection(HOST, self.port, limit=4096)
            writer.write(wire)
            row[2] = perf_counter_ns() - epoch
            await writer.drain()
            row[4], row[5] = await response(reader, media, expected, self.mode)
            if row[4] == "ok" and self.mode == "keep-alive":
                self.idle.append((reader, writer))
                writer = None

        row[1] = perf_counter_ns() - epoch
        try:
            await asyncio.wait_for(exchange(), timeout)
        except asyncio.TimeoutError:
            row[4] = "timeout"
        except ConnectionRefusedError:
            row[4] = "refused"
        except OSError as error:
            local = (errno.EMFILE, errno.ENFILE, errno.ENOBUFS, errno.EADDRNOTAVAIL, errno.EADDRINUSE)
            row[4] = "client_limit" if error.errno in local else "transport"
        except asyncio.IncompleteReadError:
            row[4] = "transport"
        except (ValueError, asyncio.LimitOverrunError):
            row[4] = "mismatch"
        finally:
            row[3] = perf_counter_ns() - epoch
            if writer:
                writer.close()

    async def close(self):
        writers = [writer for _, writer in self.idle]
        self.idle.clear()
        for writer in writers:
            writer.close()

        # close() only schedules shutdown. A peer reset also ends the
        # transport, so wait for the other sockets in that case too.
        async def closed(writer):
            try:
                await writer.wait_closed()
            except OSError:
                pass

        if writers:
            await asyncio.wait_for(asyncio.gather(*(closed(w) for w in writers)), 5)


async def arrivals(clients, rate, seconds, options):
    """Schedule from one epoch, independent of the number of completed responses."""
    rows = []
    pending = set()
    peak = 0
    failures = []

    def finished(task):
        pending.discard(task)
        # A task can finish before the next arrival. Preserve its exception
        # even after dropping it from the set of in-flight work.
        if not task.cancelled() and task.exception() is not None:
            failures.append(task.exception())

    epoch = perf_counter_ns()
    for i in range(ceil(seconds * rate)):
        planned = i * NS // rate
        delay = epoch + planned - perf_counter_ns()
        if delay > 0 or i % 16 == 0:
            await asyncio.sleep(max(delay, 0) / NS)
        row = [planned, None, None, None, "unsent", None, False]
        rows.append(row)
        if len(pending) == options.clients:
            continue
        task = asyncio.create_task(clients.request(row, i, epoch, options.timeout))
        pending.add(task)
        task.add_done_callback(finished)
        peak = max(peak, len(pending))
    await asyncio.gather(*pending)
    # Allow a full arrival interval after the last scheduled start. Include any drain.
    remaining = seconds - (perf_counter_ns() - epoch) / NS
    if remaining > 0:
        await asyncio.sleep(remaining)
    if failures:
        raise failures[0]
    if any(row[1] is not None and row[4] == "unsent" for row in rows):
        raise RuntimeError("A client task failed before recording its result")
    return dict(duration_ns=max(round(seconds * NS), max((r[3] or 0) for r in rows)),
                peak_clients=peak, rows=rows)


def percentiles(numbers):
    values = sorted(numbers)
    return {f"p{p}_ms": values[(p * len(values) - 1) // 100] / 1e6 if values else None
            for p in (50, 95, 99)}


def summarize(phases):
    rows = [row for phase in phases for row in phase["rows"]]
    counts = Counter(row[4] for row in rows)
    total = sum(phase["duration_ns"] for phase in phases)
    return dict(planned=len(rows), counts={k: counts[k] for k in RESULTS},
                elapsed_ns=total, peak_clients=max(p["peak_clients"] for p in phases),
                reused_successes=sum(row[6] and row[4] == "ok" for row in rows),
                error_fraction=(len(rows) - counts["ok"]) / len(rows),
                goodput_qps=counts["ok"] * NS / total,
                scheduled=percentiles(r[3] - r[0] for r in rows if r[4] == "ok"),
                dispatch_lag=percentiles(r[1] - r[0] for r in rows if r[1] is not None),
                wire=percentiles(r[3] - r[2] for r in rows if r[4] == "ok"))


def classification(summary, options, calibration=True):
    errors = summary["counts"]
    if errors["status"] or errors["mismatch"]:
        return "invalid"
    if (not calibration or errors["unsent"] or errors["client_limit"]
            or (summary["dispatch_lag"]["p99_ms"] or 0) > options.lag_ms):
        return "inconclusive"
    p99 = summary["scheduled"]["p99_ms"]
    if p99 is None or p99 > options.p99_ms or summary["error_fraction"] > options.max_error:
        return "outside_budget"
    return "within_budget"


@asynccontextmanager
async def serve(command, env):
    with TemporaryFile() as errors:
        server = await asyncio.create_subprocess_exec(*command, env=env, stderr=errors,
                                                      stdout=asyncio.subprocess.PIPE)
        try:
            banner = await asyncio.wait_for(server.stdout.readline(), 15)
            match = re.fullmatch(rb"Listening on http://127\.0\.0\.1:(\d+)\r?\n", banner)
            if not match or not 1 <= int(match[1]) <= 65535:
                raise RuntimeError(f"Invalid startup message {banner!r}")
            port = int(match[1])
            yield port, server.pid
            stop = Clients(port, "stop", "close")
            row = [0, None, None, None, "unsent", None, False]
            await stop.request(row, 0, perf_counter_ns(), 10)
            if row[4] != "ok":
                raise RuntimeError(f"Stop request failed {row}")
            exit_code = await asyncio.wait_for(server.wait(), 15)
            if exit_code or await server.stdout.read() or errors.tell():
                raise RuntimeError(f"Unexpected server exit or output ({exit_code})")
        finally:
            if server.returncode is None:
                server.kill()
                await server.wait()
            errors.seek(0)
            if message := errors.read(1024):
                print(message.decode(errors="replace"), file=sys.stderr)


def resources(pid):
    """Read cumulative counters between phases, outside the timed request schedule."""
    result = dict(rss_bytes=None, cpu_seconds=None, descriptors=None)
    try:
        if sys.platform == "linux":
            root = Path(f"/proc/{pid}")
            fields = (root / "stat").read_text().rsplit(") ", 1)[1].split()
            result["cpu_seconds"] = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
            result["rss_bytes"] = int(fields[21]) * os.sysconf("SC_PAGE_SIZE")
            result["descriptors"] = len(os.listdir(root / "fd"))
        elif sys.platform == "darwin":
            data = subprocess.check_output(["ps", "-p", str(pid), "-o", "rss=,time="], timeout=2)
            rss, cpu = data.split()
            result["rss_bytes"] = int(rss) * 1024
            result["cpu_seconds"] = sum(float(n) * 60 ** i for i, n in enumerate(cpu.split(b":")[::-1]))
            fds = subprocess.check_output(["lsof", "-nP", "-p", str(pid), "-Ff"], timeout=2)
            result["descriptors"] = sum(bool(re.fullmatch(rb"f\d+", fd)) for fd in fds.splitlines())
    except (ValueError, OSError, subprocess.SubprocessError):
        pass
    return result


async def phase(clients, rate, seconds, options):
    retired = clients.retired
    raw = await arrivals(clients, rate, seconds, options)
    result = summarize([raw])
    return dict(raw, summary=result, retired_idle=clients.retired - retired)


async def calibrate(options, env):
    """Bound the load generator with the same response bytes from a trivial responder."""
    controls = {}
    command = [sys.executable, "-B", str(Path(__file__).resolve()), "--reference"]
    async with serve(command, env) as (port, _):
        for mode in options.modes:
            for workload in options.workloads:
                clients = Clients(port, workload, mode)
                try:
                    for rate in options.rates + [max(options.rates) * 2]:
                        trial = await phase(clients, rate, min(options.seconds, 2), options)
                        good = (classification(trial["summary"], options) == "within_budget"
                                and trial["summary"]["counts"]["ok"] == trial["summary"]["planned"])
                        controls[workload, mode, rate] = dict(workload=workload, mode=mode, rate=rate,
                                                              passed=good, **trial)
                finally:
                    await clients.close()
    return controls


async def group(exe, env, controls, workload, mode, slots, rate, options):
    command = [exe, "0", str(slots), str(int(mode == "keep-alive"))]
    rounds = []
    calibrated = controls[workload, mode, rate]["passed"]
    for _ in range(options.rounds):
        async with serve(command, env) as (port, pid):
            initial = resources(pid)
            clients = Clients(port, workload, mode)
            try:
                warmup = await phase(clients, rate, options.warmup, options)
                before = resources(pid)
                measured = await phase(clients, rate, options.seconds, options)
                after = resources(pid)
                recovery = await phase(clients, min(100, rate), options.recovery, options)
            finally:
                await clients.close()
            # Allow the server reactor to observe EOF outside measured time.
            await asyncio.sleep(0.1)
            recovered = resources(pid)
        summary = measured["summary"]
        verdict = classification(summary, options, calibrated)
        if (mode == "keep-alive" and summary["reused_successes"] == 0
                and summary["counts"]["ok"] > 0):
            verdict = "inconclusive"
        if any(classification(check["summary"], options) == "invalid"
               for check in (warmup, measured, recovery)):
            verdict = "invalid"
        if options.smoke:
            for check in (warmup, measured, recovery):
                if check["summary"]["error_fraction"]:
                    raise RuntimeError(f"Smoke traffic failed: {check['summary']}")
            if mode == "keep-alive" and not summary["reused_successes"]:
                raise RuntimeError("Expected a persistent socket")
        rounds.append(dict(warmup=warmup, measurement=measured, recovery=recovery,
                           initial=initial, before=before, after=after, recovered=recovered,
                           verdict=verdict, recovery_verdict=classification(recovery["summary"], options)))
    merged = summarize([r["measurement"] for r in rounds])
    states = {r["verdict"] for r in rounds}
    recovery_states = {r["recovery_verdict"] for r in rounds}
    states.update(recovery_states)
    recovery_ok = recovery_states == {"within_budget"}
    verdict = "inconclusive" if "inconclusive" in states else (
        "within_budget" if states == {"within_budget"} else "outside_budget")
    if "invalid" in states:
        verdict = "invalid"
    qualified = (options.warmup >= 15 and options.seconds >= 60 and options.rounds >= 3
                 and all(r["measurement"]["summary"]["counts"]["ok"] >= 10000 for r in rounds))
    print(workload, mode, slots, rate, f"{merged['goodput_qps']:.1f} verified/s",
          f"P99 {merged['scheduled']['p99_ms']} ms", merged["counts"], verdict, flush=True)
    return dict(workload=workload, mode=mode, slots=slots, rate=rate, rounds=rounds, pooled=merged,
                calibrated=calibrated, recovery_ok=recovery_ok, verdict=verdict, qualified=qualified)


async def measure(options, exe, settings, output):
    env = {k: v for k, v in os.environ.items() if not k.startswith("CSXX_")}
    env.update(CSXX_WORKERS=str(options.workers), CSXX_MAX_JOBS="4096")
    controls = await calibrate(options, env)
    output.write('{"schema":1,"case":"listener-capacity-v1","settings":')
    json.dump(settings, output)
    output.write(',"calibration":')
    json.dump(list(controls.values()), output)
    output.write(',"curves":[')
    valid = all(classification(r["summary"], options) != "invalid" for r in controls.values())
    first = True
    capacities = []
    for workload in options.workloads:
        for mode in options.modes:
            for slots in options.slots:
                accepted = []
                for rate in options.rates:
                    result = await group(exe, env, controls, workload, mode, slots, rate, options)
                    valid = valid and result["verdict"] != "invalid"
                    if result["qualified"] and result["verdict"] == "within_budget":
                        accepted.append(rate)
                    if not first:
                        output.write(",")
                    first = False
                    json.dump(result, output, separators=(",", ":"))
                    del result
                capacities.append(dict(workload=workload, mode=mode, slots=slots,
                                       highest_qualified_rate=max(accepted, default=None)))
    output.write('],"capacity":')
    json.dump(capacities, output)
    output.write(',"complete":true,"responses_valid":' + json.dumps(valid) + '}\n')
    if not valid:
        raise RuntimeError("Invalid status, headers or body. Inspect the saved response counts.")


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", default="csxx")
    parser.add_argument("--output", required=True, type=Path)
    profiles = parser.add_mutually_exclusive_group()
    profiles.add_argument("--smoke", action="store_true", help="CI correctness only")
    profiles.add_argument("--quick", action="store_true", help="short, exploratory curves")
    parser.add_argument("--slots", help="comma-separated handler limits in 1..16")
    parser.add_argument("--rates", help="comma-separated integer offered rates in 1..20000")
    parser.add_argument("--workloads", default="fixed,json")
    parser.add_argument("--modes", default="close,keep-alive")
    parser.add_argument("--workers", type=int, default=1)
    parser.add_argument("--clients", type=int, default=128)
    parser.add_argument("--timeout", type=float, default=2.0)
    parser.add_argument("--lag-ms", type=float, default=5)
    parser.add_argument("--p99-ms", type=float, default=20)
    parser.add_argument("--max-error", type=float, default=0.001)
    parser.add_argument("--warmup", type=float)
    parser.add_argument("--seconds", type=float)
    parser.add_argument("--recovery", type=float)
    parser.add_argument("--rounds", type=int)
    args = parser.parse_args(argv)
    for key, smoke, quick, full in (
        ("slots", "2", "1,2,4,8,16", "1,2,4,8,16"),
        ("rates", "40", "250,1250", "250,1000,2000"),
        ("seconds", 0.25, 1, 60), ("warmup", 0.05, 0.2, 15),
        ("recovery", 0.1, 0.25, 3), ("rounds", 1, 1, 3),
    ):
        if getattr(args, key) is None:
            setattr(args, key, smoke if args.smoke else quick if args.quick else full)
    for key, allowed in (("modes", {"close", "keep-alive"}), ("workloads", {"fixed", "json"}),
                         ("slots", range(1, 17)), ("rates", range(1, 20001))):
        items = getattr(args, key).split(",")
        if isinstance(allowed, range):
            try:
                items = list(map(int, items))
            except ValueError:
                parser.error(f"invalid --{key}")
        if len(set(items)) != len(items) or not all(item in allowed for item in items):
            parser.error(f"invalid or duplicate --{key}")
        setattr(args, key, items)
    if not (1 <= args.workers <= 128 and 1 <= args.clients <= 128 and 1 <= args.rounds <= 30
            and 0 < args.warmup <= 300 and 0 < args.seconds <= 600 and 0 < args.recovery <= 60
            and 0 < args.timeout <= 60 and 0 < args.lag_ms <= 60000 and 0 < args.p99_ms <= 60000
            and 0 <= args.max_error < 1):
        parser.error("invalid run duration, worker count or budget")
    if max(args.rates) * (args.seconds + args.warmup) * args.rounds > 1500000:
        parser.error("run fewer than 1,500,001 requests per rate and slot group")
    if len(args.rates) > 16:
        parser.error("use at most 16 rates per invocation")
    if args.output.exists() or args.output.is_symlink():
        parser.error("choose a new output path")
    return args


def main():
    args = arguments()
    compiler = log_ab.compiler_path(args.compiler)
    with TemporaryDirectory(prefix="csxx loopback ") as tmp:
        project = Path(tmp) / SOURCE.name
        shutil.copytree(SOURCE, project, ignore=shutil.ignore_patterns("bin", "obj"))
        subprocess.run([compiler, "build", project, "--release"], timeout=120, check=True)
        exe = project / "bin/Release" / ("CapacityApi.exe" if os.name == "nt" else "CapacityApi")
        settings = {k: v for k, v in vars(args).items() if k not in ("compiler", "output")}
        settings.update(host=log_ab.host(), python=platform.python_version(),
                        compiler=log_ab.version(compiler, "--version"),
                        clang=log_ab.version(os.getenv("CSXX_CLANG", "clang"), "--version"),
                        compiler_sha256=log_ab.digest(compiler), binary_sha256=log_ab.digest(exe),
                        source_sha256={p.name: log_ab.digest(p) for p in project.iterdir()
                                       if p.is_file() and p.suffix in (".csxx", ".csxxproj")},
                        runner_sha256=log_ab.digest(Path(__file__)), flags=["--release"],
                        fixtures={f"{w}/{m}": hashlib.sha256(b"".join(c[0] for c in fixtures(w, m))).hexdigest()
                                  for w in args.workloads for m in args.modes},
                        columns=COLUMNS)
        with args.output.open("x", encoding="utf-8") as out:
            asyncio.run(measure(args, exe, settings, out))


if __name__ == "__main__":
    if sys.argv[1:] == ["--reference"]:
        asyncio.run(control_server())
    else:
        main()
