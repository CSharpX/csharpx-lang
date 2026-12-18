"""Validate a FlushProbe CSV and summarize timing in integer nanoseconds."""

import argparse
import csv
from hashlib import sha256
import io
import json
import math
from pathlib import Path
import re

HEADER = "mode,hz,seconds,slot,scheduled_ns,issued_ns,post_write_ns,end_ns".split(",")
NS = 1_000_000_000


def require(ok, message):
    if not ok:
        raise ValueError(message)


def uint(value):
    require(re.fullmatch(r"0|[1-9][0-9]{0,18}", value), "Invalid decimal field")
    number = int(value)
    require(number < 2**63, "Value exceeds Int64")
    return number


def summary(samples):
    ordered = sorted(samples)
    n = len(ordered)
    return dict(p50=ordered[(n - 1) // 2], p99=ordered[n - 1 - n // 100],
                p999=ordered[n - 1 - n // 1000], max=ordered[-1],
                max_slot=samples.index(ordered[-1]),
                over_100ms=sum(t > NS // 10 for t in ordered))


def verify(path, mode=None, seconds=None, hz=None):
    return read_trace(path, mode, seconds, hz)[0]


def read_trace(path, mode=None, seconds=None, hz=None):
    """Return the validated summary and the exact flush intervals from the same bytes."""
    payload = path.read_bytes()
    # Windows PowerShell's legacy output redirection writes UTF-16 with a BOM.
    encoding = "utf-16" if payload[:2] in (b"\xff\xfe", b"\xfe\xff") else "utf-8-sig"
    rows = list(csv.reader(io.StringIO(payload.decode(encoding)), strict=True))
    require(2 <= len(rows) <= 6001 and rows[0] == HEADER, "Invalid CSV header or row count")
    require(all(len(row) == len(HEADER) for row in rows), "Invalid column count")
    kind, rate, duration = rows[1][:3]
    require(kind in ("durable", "buffered") and mode in (None, kind), "Unexpected mode")
    rate, duration = uint(rate), uint(duration)
    require(10 <= rate <= 25 and hz in (None, rate), "Unexpected write rate")
    require(1 <= duration <= 240 and seconds in (None, duration), "Unexpected duration")
    require(len(rows) - 1 == rate * duration, "Missing or extra rows")
    epoch = uint(rows[1][4])
    previous = epoch
    intervals = []
    deltas = []
    timings = dict(dispatch=[], write=[], flush=[], service=[], scheduled=[])
    for i, row in enumerate(rows[1:]):
        require(row[:3] == rows[1][:3], "Mixed configurations")
        slot, due, issue, written, end = map(uint, row[3:])
        require(slot == i and due == epoch + i * NS // rate, f"Changed schedule at slot {i}")
        require(max(previous, due) <= issue <= written <= end, f"Clock order at slot {i}")
        deltas.extend([issue - previous, written - issue, end - written])
        timings["dispatch"].append(issue - due)
        timings["write"].append(written - issue)
        timings["flush"].append(end - written)
        timings["service"].append(end - issue)
        timings["scheduled"].append(end - due)
        intervals.append((written, end))
        previous = end
    steps = [d for d in deltas if d]
    require(steps, "Clock never advanced")
    report = dict(schema=1, mode=kind, hz=rate, seconds=duration, slots=rate * duration,
                bytes=rate * duration * 4096, sha256=sha256(payload).hexdigest(),
                measured_span_ns=previous - epoch, observed_step_gcd_ns=math.gcd(*steps),
                min_positive_step_ns=min(steps), zero_steps=len(deltas)-len(steps),
                timing_ns={name: summary(values) for name, values in timings.items()})
    return report, epoch, intervals


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", type=Path)
    parser.add_argument("--mode", choices=("durable", "buffered"))
    parser.add_argument("--seconds", type=int)
    parser.add_argument("--hz", type=int)
    args = parser.parse_args()
    try:
        print(json.dumps(verify(**vars(args)), indent=2))
    except (OSError, ValueError, csv.Error) as exc:
        parser.error(str(exc))
