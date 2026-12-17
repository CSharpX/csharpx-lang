# Fixed-rate client diagnostics

Use the [arrival driver](README.md) for performance results. To investigate
a tail event, run the client probe with the same settings and a fresh pair
of file names. It observes the driver's queue, HTTP connections and
validation in one process. It leaves the schema 1 report unchanged and
adds a separate diagnostic file. Extra clock reads and bookkeeping affect
timing. Repeat comparisons with identical instrumentation and confirm any
improvement with the probe disabled.

## Capture a native run

Run from the repository root. Use Python 3.11 or newer on Windows. Replace
the compiler path with the executable on your host. Each command below is
one line.

~~~sh
python -B benchmarks/store_client_probe.py --compiler target/release/csxx --rate 1200 --seconds 15 --clients 32 --slots 64 --workers 4 --backlog 1200 --sqlite-tail --output target/native32.json --client-sidecar target/native32.client.json
python -B benchmarks/store_client_probe.py --verify target/native32.json --client-sidecar target/native32.client.json
python -B benchmarks/store_arrivals.py --verify target/native32.json
~~~

The probe forwards native settings, database placement, optional SQL
tracing, timing gates and drop policy to the arrival driver. Capture with
fresh output paths. A missed timing gate retains both files and fails the
command. The driver checks its gates during replay too. For an exploratory
overload test use `--allow-drops` on both commands. Dropped requests
remain incomplete and invalidate enabled timing gates.

Repeat with 64 clients and new file names while keeping the compiler,
application, database volume, workers, slots, backlog and offered rate
fixed. Compare the response completion rate, queued and in-flight requests
and issued latency over the same windows. More clients can move waiting
into the server. Stop increasing concurrency if completions stay flat and
issued latency rises.

## Join the client events

The sidecar uses schema `store-client-probe-v1`. Its run ID is the first 16
hex digits of the raw report's SHA-256. Replay checks the full byte digest,
probe source digest, time origin, warmup and summary. Keep both original
files together. Reformatting the raw JSON changes the digest. Replay checks
consistency and cannot recreate the original network traffic.

All observations use the same monotonic `backend_soak.trace_clock` as the
driver. `frequency_hz` is 1,000,000,000 for timestamps already in
nanoseconds. `epoch_ns`, `seed_ns` and the per-client warmup triples in
`warmups_ns` are absolute readings. Each triple contains issue, response end
and validation end in client order. The first two readings of the first
warmup must equal the raw seed. Subtract the epoch from absolute SQLite
times before comparing to timed events.

Join `events[i]` to `rows[i]` by planned arrival index. A drop has a null
event. The `columns` array names the fields. Timed event timestamps are
nanoseconds relative to the epoch. The only duration in an event is
`previous_end_gap_ns`. Collection uses one slot per offer up to the driver's
250,000 limit. It records no request bodies and writes the file after load.

| Summary | Per-request interval |
| --- | --- |
| `release_to_dequeue` | Scheduler release through return from the client's queue get, including thread scheduling |
| `dequeue_to_issue` | Queue return through start of the HTTP request, including idle socket retirement |
| `validation` | Body read completion through return from the driver's response, connection and JSON checks |
| `previous_end_gap` | Previous response end through this client's next dequeue, including previous validation |
| `previous_validation_gap` | Previous validation end through this client's next dequeue, including idle time |
| `reconnect` | Actual TCP connect start through completion inside the issued HTTP interval |

The first timed gap per client references that client's warmup. Both gap
distributions exclude that initial gap. Initial connections are excluded
from reconnect counts. Replay checks socket rotation after 1,000 responses
including warmup and the driver's ten-second idle rule. Each client has
request and reconnect counts. A metric with no samples is null. Compute
intervals per request before taking quantiles. A long gap can reflect an
empty queue, so inspect released work before inferring client saturation.

## Calibrate the local load generator

~~~sh
python -B benchmarks/store_client_probe.py --calibrate --rate 1200 --seconds 15 --clients 32 --backlog 1200 --output target/loopback32.json
python -B benchmarks/store_client_probe.py --calibrate --verify target/loopback32.json
~~~

This mode starts a separate Python process on an ephemeral IPv4 loopback
port. The fixture always returns HTTP 201 to driver requests with the
submitted text, revision 1 and a sequential ID. It closes each socket
after 1,000 responses. It runs no CSharpX service and opens no database.
The driver still schedules requests, reuses sockets and validates JSON.
The fixture also consumes host resources, so a bottleneck here can arise
in either the generator or the responder.

Calibration has a separate `store-client-calibration-v1` schema and
`loopback-no-database` mode. One file holds the raw rows, summary and
`client_probe` observations. It cannot pass native report replay. Keep
calibration files out of write throughput comparisons and release gates.
