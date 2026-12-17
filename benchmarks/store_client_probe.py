"""Capture optional client timings for store_arrivals or calibrate on a loopback fixture."""

import argparse
from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import count
import json
import multiprocessing
from pathlib import Path
import platform
from socketserver import TCPServer
import sys
from threading import local, Lock
from typing import NamedTuple
from unittest.mock import patch

import store_arrivals as fixed
from store_arrivals import NS, Row, backend, digest, distribution, require, trace_clock


class Event(NamedTuple):
    client: int
    dequeue_ns: int
    validated_ns: int
    previous_end_gap_ns: int
    reconnect_start_ns: int | None
    reconnect_end_ns: int | None


class Capture:
    def __init__(self):
        self.warmups = []
        self.events = []
        self.epoch = None


@contextmanager
def capture():
    """Observe one invocation of fixed.traffic in this process, including the warmups."""
    record = Capture()
    current = local()
    schedule = fixed.schedule

    def start(pending, rows, rate):
        require(record.epoch is None, "probe", "Capture each trial separately")
        record.events = [None] * len(rows)
        record.epoch = schedule(pending, rows, rate)
        return record.epoch

    class Pending(fixed.Queue):
        def get(self, *args, **kwargs):
            job = super().get(*args, **kwargs)
            if job is not None:
                current.dequeue = trace_clock()
                current.index, _, _, current.epoch = job
            return job

    class Client(backend.Session):
        def __init__(self, *args):
            super().__init__(*args)
            connect = self.conn.connect

            def observed_connect():
                current.connect_start = trace_clock()
                connect()
                current.connect_end = trace_clock()

            self.conn.connect = observed_connect

        def send(self, verb, *args, **kwargs):
            if verb != "POST":
                return super().send(verb, *args, **kwargs)
            current.connect_start = None
            result = super().send(verb, *args, **kwargs)
            validated = trace_clock()
            _, _, begin, end = self.timings[-1]
            if not hasattr(current, "index"):
                # Warmups are serial and follow the driver's client numbering.
                self.number = len(record.warmups)
                record.warmups.append([begin, end, validated])
            else:
                epoch = current.epoch
                reconnect = current.connect_start is not None
                record.events[current.index] = Event(
                    self.number, current.dequeue - epoch, validated - epoch, current.dequeue - self.previous,
                    current.connect_start - epoch if reconnect else None,
                    current.connect_end - epoch if reconnect else None)
            self.previous = end
            return result

    with patch.object(fixed, "Queue", Pending), patch.object(fixed, "schedule", start), \
            patch.object(backend, "Session", Client):
        yield record


def summarize(rows, clients, epoch, seed, warmups, events):
    """Reconstruct each serial client timeline and audit actual TCP connects."""
    require(type(epoch) is int and len(warmups) == clients and warmups[0][:2] == list(seed)
            and all(type(x) is int for x in seed) and len(events) == len(rows),
            "probe", "Wrong clock calibration or missing arrivals")
    previous, validated = [], []
    last = 0
    for begin, end, done in warmups:
        require(all(type(x) is int for x in (begin, end, done)) and last <= begin <= end <= done <= epoch,
                "probe", "Invalid warmup timeline")
        last = done
        previous.append(end - epoch)
        validated.append(done - epoch)
    usage = [dict(requests=0, reconnects=0) for _ in range(clients)]
    socket_requests = [1] * clients
    samples = dict(release_to_dequeue=[], dequeue_to_issue=[], validation=[],
                   previous_end_gap=[], previous_validation_gap=[], reconnect=[])
    for row, data in zip(rows, events):
        if row.result == "dropped":
            require(data is None, "probe", "Dropped arrival has a client event")
            continue
        require(row.result == "ok" and data is not None and len(data) == len(Event._fields),
                "probe", "Missing successful client event")
        client, dequeue, done, gap, connect, connected = data
        require(all(type(x) is int for x in data[:4]) and row.client == client and
                max(row.release_ns, validated[client]) <= dequeue <= row.issue_ns <= row.end_ns <= done and
                gap == dequeue - previous[client], "probe", "Invalid client timing or previous response gap")
        # The idle test occurs between dequeue and issue. A threshold crossed
        # during that interval can legitimately produce either outcome.
        rotated = socket_requests[client] == 1000
        if connect is None:
            require(connected is None and not rotated and gap <= 10 * NS, "probe", "Missing reconnect")
        else:
            require(type(connect) is type(connected) is int and
                    row.issue_ns <= connect <= connected <= row.end_ns and
                    (rotated or row.issue_ns - previous[client] > 10 * NS),
                    "probe", "Unexpected or invalid reconnect")
            socket_requests[client] = 0
            usage[client]["reconnects"] += 1
            samples["reconnect"].append(connected - connect)
        samples["release_to_dequeue"].append(dequeue - row.release_ns)
        samples["dequeue_to_issue"].append(row.issue_ns - dequeue)
        samples["validation"].append(done - row.end_ns)
        if usage[client]["requests"]:
            samples["previous_end_gap"].append(gap)
            samples["previous_validation_gap"].append(dequeue - validated[client])
        usage[client]["requests"] += 1
        socket_requests[client] += 1
        previous[client], validated[client] = row.end_ns, done
    return dict(clients=usage, reconnects=len(samples["reconnect"]),
                **{k: distribution(v) if v else None for k, v in samples.items()})


def diagnostics(report, warmups, events):
    rows = [Row(*row) for row in report["rows"]]
    epoch, seed = report["epoch_ns"], report["seed_ns"]
    summary = summarize(rows, report["settings"]["clients"], epoch, seed, warmups, events)
    return dict(probe_sha256=digest(Path(__file__)), clock="backend_soak.trace_clock",
                frequency_hz=NS, epoch_ns=epoch, seed_ns=list(seed), warmups_ns=warmups,
                columns=list(Event._fields), events=events, summary=summary)


def same(actual, expected):
    """Distinguish JSON booleans from numeric zero and one during replay."""
    def canonical(value):
        return json.dumps(value, sort_keys=True, allow_nan=False)

    # Raw arrays have already been checked per record. Avoid re-encoding
    # them when both objects reference the same arrays.
    return isinstance(actual, dict) and actual.keys() == expected.keys() and all(
        actual[k] is v or canonical(actual[k]) == canonical(v) for k, v in expected.items())


def sidecar(raw, warmups, events):
    report = json.loads(raw)
    require(report["schema"] == 1 and report["columns"] == list(Row._fields)
            and report["runner_sha256"] == digest(Path(fixed.__file__)), "probe", "Wrong arrival driver")
    sha = hashlib.sha256(raw).hexdigest()
    return dict(schema="store-client-probe-v1", run_id=sha[:16], report_sha256=sha,
                **diagnostics(report, warmups, events))


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("x", encoding="utf-8") as output:
        json.dump(data, output, allow_nan=False, separators=(",", ":"))
        output.write("\n")


def save(record, report_path, sidecar_path):
    """Call only after the unmodified arrival report has been closed."""
    raw = report_path.read_bytes()
    data = sidecar(raw, record.warmups, record.events)
    require(record.epoch == data["epoch_ns"], "probe", "Wrong capture epoch")
    write(sidecar_path, data)
    return data["summary"]


def verify(report_path, sidecar_path):
    """Check the join after the caller has replayed the original report."""
    data = json.loads(sidecar_path.read_bytes())
    expected = sidecar(report_path.read_bytes(), data["warmups_ns"], data["events"])
    require(same(data, expected), "probe", "Incorrect report hash, clock or client summary")
    return expected["summary"]


class Success(BaseHTTPRequestHandler):
    """Loopback-only success responses for the driver's bounded POST bodies."""
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True
    requests = 0

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        if self.path != "/notes" or not 0 < length <= 256:
            self.send_error(400)
            return
        body = self.rfile.read(length)
        with self.server.lock:
            number = next(self.server.ids)
        # Echo the driver's JSON text verbatim. No persistence or service logic.
        content = body[:-1] + b',"revision":1,"id":' + str(number).encode() + b'}'
        self.requests += 1
        self.send_response_only(201)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(content)))
        if self.requests == 1000:
            self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, *args):
        pass


class Fixture(ThreadingHTTPServer):
    request_queue_size = 128

    def server_bind(self):
        # HTTPServer normally attempts reverse DNS before reporting readiness.
        # This numeric loopback fixture has no need for a canonical host name.
        TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


def serve_success(pipe, stop):
    with Fixture(("127.0.0.1", 0), Success) as server:
        server.ids, server.lock = count(1), Lock()
        server.timeout = 0.1
        pipe.send(server.server_port)
        pipe.close()
        while not stop.is_set() and multiprocessing.parent_process().is_alive():
            server.handle_request()


@contextmanager
def loopback():
    """Keep fixture callbacks off the load generator's interpreter."""
    ctx = multiprocessing.get_context("spawn")
    parent, child = ctx.Pipe(duplex=False)
    stop = ctx.Event()
    process = ctx.Process(target=serve_success, args=(child, stop))
    with parent, child:
        process.start()
        child.close()
        try:
            require(parent.poll(30), "calibration", "Fixture startup timed out")
            yield parent.recv()
        finally:
            stop.set()
            process.join(5)
            if process.is_alive():
                process.terminate()
                process.join()
    require(process.exitcode == 0, "calibration", "Fixture did not shut down cleanly")


def validate_calibration(settings):
    require(set(settings) == {"rate", "seconds", "clients", "backlog"}, "settings", "Wrong fixture settings")
    fixed.validate(dict(**settings, slots=settings["clients"], workers=1, sqlite_tail=False, passive_checkpoint=False))


def calibrate(settings):
    validate_calibration(settings)
    bodies = [fixed.payload(i) for i in range(settings["rate"] * settings["seconds"])]
    with loopback() as port, capture() as record:
        rows, seed, epoch = fixed.traffic(port, settings, bodies)
    report = dict(schema="store-client-calibration-v1", mode="loopback-no-database", settings=settings,
                  platform=platform.platform(), python=platform.python_version(), seed_ns=list(seed), epoch_ns=epoch,
                  runner_sha256=digest(Path(fixed.__file__)), drivers_sha256=fixed.dependencies(),
                  input_sha256=fixed.inputs(len(rows)), columns=list(Row._fields), rows=rows,
                  summary=fixed.summarize(rows, settings))
    report["client_probe"] = diagnostics(report, record.warmups, record.events)
    return report


def verify_calibration(report):
    require(report["schema"] == "store-client-calibration-v1" and report["mode"] == "loopback-no-database"
            and report["columns"] == list(Row._fields) and report["runner_sha256"] == digest(Path(fixed.__file__))
            and report["drivers_sha256"] == fixed.dependencies() and "verified" not in report and "sqlite" not in report,
            "calibration", "Wrong calibration format or driver")
    validate_calibration(report["settings"])
    rows = [Row(*r) for r in report["rows"]]
    summary = fixed.summarize(rows, report["settings"])
    require(not summary["faults"] and same(report["summary"], summary)
            and report["input_sha256"] == fixed.inputs(len(rows)), "calibration", "Invalid fixture results")
    probe = report["client_probe"]
    require(same(probe, diagnostics(report, probe["warmups_ns"], probe["events"])),
            "calibration", "Invalid fixture client timings")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False,
                                     epilog="Calibration accepts --rate, --seconds, --clients, --backlog "
                                            "and --allow-drops. See store_arrivals.py --help for native options.")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--client-sidecar", type=Path, help="Client diagnostics alongside a native arrival report")
    mode.add_argument("--calibrate", action="store_true", help="Separate loopback client calibration without SQLite")
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--output", type=Path)
    action.add_argument("--verify", type=Path)
    args, rest = parser.parse_known_args()
    if args.calibrate:
        defaults = dict(rate=400, seconds=30, clients=32, backlog=None)
        for key in defaults:
            parser.add_argument("--" + key, type=int)
        parser.add_argument("--allow-drops", action="store_true")
        args = parser.parse_args()
        if args.verify:
            report = json.loads(args.verify.read_bytes())
            verify_calibration(report)
            for key in defaults:
                if vars(args)[key] is not None and vars(args)[key] != report["settings"][key]:
                    parser.error(f"Calibration has a different --{key}")
        else:
            if sys.platform == "win32" and sys.version_info < (3, 11):
                parser.error("Use Python 3.11+ for high-resolution sleep on Windows")
            if args.output.exists():
                parser.error("Choose a fresh calibration file")
            settings = {k: v if vars(args)[k] is None else vars(args)[k] for k, v in defaults.items()}
            if settings["backlog"] is None:
                settings["backlog"] = 4 * settings["clients"]
            report = calibrate(settings)
            verify_calibration(report)
            write(args.output, report)
        print(json.dumps(dict(mode=report["mode"], summary=report["summary"])))
        if report["summary"]["dropped"] and not args.allow_drops:
            parser.error("Calibration dropped one or more arrivals")
        return

    if args.verify:
        with patch.object(sys, "argv", [fixed.__file__, "--verify", str(args.verify), *rest]):
            fixed.main()
        verify(args.verify, args.client_sidecar)
        print("Verified client events, report hash and clock calibration.")
        return
    if args.client_sidecar.exists() or args.output.resolve() == args.client_sidecar.resolve():
        parser.error("Choose a separate fresh client sidecar file")
    with patch.object(sys, "argv", [fixed.__file__, "--output", str(args.output), *rest]), capture() as record:
        try:
            fixed.main()
        except SystemExit:
            # The original driver preserves the raw report before failing a gate.
            if record.epoch is not None:
                save(record, args.output, args.client_sidecar)
            raise
    print(json.dumps(save(record, args.output, args.client_sidecar)))


if __name__ == "__main__":
    main()
