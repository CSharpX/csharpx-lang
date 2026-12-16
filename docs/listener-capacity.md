# Measuring loopback listener capacity

Use [the scheduled-arrival runner](../benchmarks/listener_capacity.py) to see
what happens as a native [CapacityApi](../examples/CapacityApi/Program.csxx)
falls behind. The clock sets a schedule of
arrivals. Waiting for a response never moves the next scheduled arrival.
This makes queueing, overload replies and generator saturation visible.
The separate [ConcurrentApi benchmark](../benchmarks/concurrent_api.py)
measures clients that each wait for their previous response.

## Run

Use a source checkout with Python 3.10+, Clang and a built compiler. Choose a
fresh output path. The runner builds a Release binary in a temporary directory
and starts its own servers on OS-assigned IPv4 loopback ports. It accepts no
remote endpoint. The source works with the 0.22 SDK for baseline comparisons.

```sh
python3 -B benchmarks/test_listener_capacity.py
python3 -B benchmarks/listener_capacity.py --compiler target/release/csxx --smoke --output target/listener-smoke.json
python3 -B benchmarks/listener_capacity.py --compiler target/release/csxx --quick --output target/listener-explore.json
```

| Profile | Application slots | Requests/s | Warmup / timed / recovery, seconds | Rounds |
| --- | --- | --- | --- | --- |
| `--smoke` | 2 | 40 | 0.05 / 0.25 / 0.1 | 1 |
| `--quick` | 1, 2, 4, 8, 16 | 250, 1250 | 0.2 / 1 / 0.25 | 1 |
| Default | 1, 2, 4, 8, 16 | 250, 1000, 2000 | 15 / 60 / 3 | 3 |

Smoke checks correctness, including actual socket reuse. Quick curves are
exploratory. A full default sweep covers 60 combinations in about four
hours and can generate several gigabytes of sample data. Use a quiet host.
For a focused run, keep the default durations and choose one or more points.

```sh
python3 -B benchmarks/listener_capacity.py --compiler target/release/csxx \
  --slots 8 --rates 500 --workloads json --modes keep-alive \
  --workers 1 --clients 128 --p99-ms 20 --max-error 0.001 --lag-ms 5 \
  --output target/listener-json.json
```

The comma-separated lists `--slots`, `--rates`, `--workloads` and `--modes`
select a matrix. Override durations with `--warmup`, `--seconds`, `--recovery`
and `--rounds`. Use identical inputs, settings, toolchain and machine for a
comparison. Run a repeat with the same binary to check variance. Each point
runs all rounds together. Repeat in reverse order to check for drift.

## Workloads and limits

- `fixed` sends `GET /fixed` and requires HTTP 200, `text/plain` and exactly
  `ok`. `json` posts a repeating sequence of 32 integer arrays to `/sum`.
  Each array contains 64 signed values. The client computes the expected
  compact JSON count and sum independently. It checks the media type,
  status, framing and full response bytes.
- `close` makes a new TCP connection for each request and waits for EOF.
  `keep-alive` uses the most recently available socket or opens a new one.
  It discards idle sockets already known to be closing, reset or at EOF
  before assignment. Each phase records the number discarded in `retired_idle`.
  One request can be in flight on each socket. The runner verifies the
  response connection policy, counts successful reuses and never retries
  a failed exchange. The example sends a validated HTTP 503 `busy` reply
  with `Connection: close` when its application slots are occupied.
- Slot count controls the number of admitted handlers and their writes.
  The example maintains one extra exchange for admission and a fixed
  listener limit of 128. A slow request can occupy an exchange. See
  [listener lifetime and reuse](http-server.md#persistent-connections).
  The experiment keeps one compute worker by default, sets
  `CSXX_MAX_JOBS=4096` and removes inherited `CSXX_` instrumentation
  from the measured process.
- The client targets `ceil(seconds × rate)` arrivals per phase. It sets
  planned time to the integer nanosecond part of `i × 10⁹ / rate` starting
  at zero. The event loop may launch overdue arrivals together. The default
  limit of 128 client tasks caps pending work. A full client records an
  unsent arrival. The default two-second `--timeout` covers connecting,
  sending and reading after dispatch.
- Before timing, a separate Python process serves precomputed replies for
  the same requests over loopback. Calibration uses each requested rate
  and twice the highest rate for up to two seconds each. A control passes
  only if every response succeeds and both tail and dispatch budgets hold.
  The highest passing control rate is an observed lower bound for this
  client and responder pair. A failed control can also reflect the
  reference responder or shared host. A passing short calibration does
  not guarantee sustained generator headroom.
- Each measured round starts a fresh native server, warms the socket pool,
  drives the offered rate, drains outstanding exchanges and probes recovery
  at the lower of 100 requests/s and the selected rate. Recovery uses the
  same workload and client pool. The runner closes the clients, asks the
  server to stop and requires clean shutdown. It records server RSS,
  cumulative CPU seconds and open descriptors where available on Linux
  or macOS. Snapshots cover startup (`initial`), the end of warmup (`before`),
  the end of measurement (`after`) and 100 ms after draining idle client
  connections (`recovered`). Missing counters are null. A server can still
  be processing EOF or keeping its allocator arenas. These samples can
  miss peaks and cannot establish leak freedom. Resource sampling and
  summary calculations add gaps between phases.

## Read the report

Check the process exit status, `complete` and `responses_valid` before
interpreting a report. A partial write can leave an incomplete file.
`settings` records compiler, binary, runner, fixture and example digests,
host, flags and budgets. `calibration` contains the control measurements.
Each `curves` entry identifies one workload, mode, slot count and offered
rate. Each round includes `warmup`, `measurement` and `recovery` phases.
The `pooled` summary combines measured samples from all rounds.

Each `rows` array uses `settings.columns`. Times are nanoseconds from the
start of that phase. A missing event is null.

| Column | Event |
| --- | --- |
| `planned_ns` | Scheduled arrival |
| `started_ns` | Dispatch to a client, before any connection setup |
| `sent_ns` | Handoff to the stream writer, before drain |
| `completed_ns` | Client observes completion or failure, including validation |
| `result` | One terminal outcome per planned request |
| `status` | HTTP status when available |
| `reused` | A socket from the idle pool was selected |

`scheduled` measures successful completion from the planned arrival.
`dispatch_lag` measures actual start minus planned arrival for attempted
requests. `wire` measures successful completion from writer handoff and
includes local buffering. Each percentile sorts individual observations
and picks one-based rank `ceil(p × n)`. Empty distributions have null
percentiles. Small samples make P99 particularly unstable.

Goodput divides verified successes by the larger of the scheduled window
and the last completion time, summing phase durations across rounds.
Error fraction uses **all planned arrivals** as the denominator. Counts
distinguish `unsent`, `client_limit`, `timeout`, `refused`, `overload`
(validated 503), `transport`, unexpected `status` and `mismatch`. Read
these counts beside latency because failures are absent from successful
latency percentiles.

The [0.22 and 0.23 exploratory curves](../benchmarks/results/listener-0.23/README.md)
include the raw control and service records for all five handler limits.

## What qualifies

The default budgets are 20 ms scheduled P99, 0.1% errors and 5 ms P99
dispatch lag. A failed matching control, local resource exhaustion,
unsent arrivals or excessive dispatch lag makes a measured round
`inconclusive`. Persistent traffic with successful replies but no socket
reuse also falls in this category. An unexpected status or response
mismatch invalidates the run. Smoke runs additionally require clean
traffic in every native phase.

A group must pass the budgets in **every** measured round and recovery
probe. Check `verdict` and `recovery_verdict` separately. An inconclusive
recovery probe makes the group inconclusive unless a response is invalid.
`qualified` describes sample coverage only. It requires at least
15 seconds of warmup, 60 seconds of measurement, 10,000 verified
successes per measured round and three rounds. `capacity` reports the
highest tested offered rate meeting both sample coverage and budgets,
or null if no tested point qualifies. A single passing point establishes
only that tested load. Inspect the entire curve for nonmonotonic behavior,
overload and resource recovery. These measurements cover local HTTP/1.1
on a shared client and server host. They cannot establish public network,
TLS or production capacity.
