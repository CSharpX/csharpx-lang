# StoreApi at a fixed offered write rate

This loopback workload sends unique JSON `POST /notes` requests to the native
[StoreApi](../../examples/StoreApi/README.md). Unlike the [paired CRUD
workload](../../docs/latency.md), a previous response never determines the
next arrival time. It measures the cost of persistent inserts into a growing
table. It does not measure updates, deletes or a mixed backend workload.

## Diagnose a slow trial

- [Evaluate the guarded burst policy](burst-window/README.md) with the
  existing Windows protocol. Count ordinary and burst timers separately
  in an instrumented run.
- [Count WAL syncs for an alternative writer](sync-counts.md) on a
  separate instrumented run. Keep these reports out of the latency gate.
- [Run the append-window comparison](append-window/README.md) on a private
  Windows volume, then [replay both periods](paired.md) with per-trial
  latency, queue and recovery checks.
- [Run ArrivalAudit](../../examples/ArrivalAudit/README.md) to summarize one
  or more verified trials with a native CSharpX program.
- [Compare buffered and synchronized writes](FlushProbe/README.md) on the
  same volume in a separate time window, with no database or HTTP traffic.
- [Reconstruct the waiting queue and in-flight requests](analysis.md) from
  the original schedule, including the worst rolling three seconds.
- [Repeat the same native binary](series.md) to estimate host variance and
  compare a single change in database placement, clients or workers.
- [Calibrate the clients](client.md) or record dequeue, validation and reconnect events.
- [Trace the writer](writer.md) in a private build and [align its phases](phases.md)
  with the client timeline. Keep diagnostic runs separate from acceptance.

## Run

Use Python 3.11 or newer on Windows for high-resolution sleeps. Run from
the repository root with a fresh output path. Replace `python3` with
`python` and append `.exe` to the compiler path where appropriate.

```sh
cargo build --locked --release
python3 -B benchmarks/test_store_arrivals.py
python3 -B benchmarks/store_arrivals.py --compiler target/release/csxx \
  --rate 400 --seconds 30 --clients 32 --slots 64 --workers 4 \
  --sqlite-tail --output target/arrivals.json
python3 -B benchmarks/store_arrivals.py --verify target/arrivals.json \
  --compiler target/release/csxx
```

For a controlled comparison, use the same compiler and options on one host.
Add `--project /path/to/examples/StoreApi` to measure or replay a different
application source directory with the current router. Use
`--passive-checkpoint` to opt into background maintenance in an application
that supports it. With `--sqlite-tail`, add `--require-checkpoint` to
require at least one recorded maintenance call across the service lifetime.
Replay enforces this requirement even without the switch. It checks that
the task ran, without asserting success or the number of frames copied.
Keep `--sqlite-tail` consistent across runs. Alternate
the run order, retain every trial and compare the same arrival rates.
Choose at most 250,000 offers per report. A short smoke test checks the
driver and has too few observations to characterize P99.9.

Use `--database-dir PATH` for a [specific data volume](../../docs/latency.md#validate-the-data-volume).
The runner owns a temporary child of that existing directory. The executable
and logs remain in the normal workspace. Omit the flag to replay a report
on a different host. Supplying it to `--verify` checks the custom placement
flag and drive label, without opening a database. The report cannot identify
an exact directory or physical device.

## Read the report

A fresh database receives one serialized warmup write per client. The
scheduler then releases `rate × seconds` arrivals, one for each planned
time `floor(index × 1,000,000,000 / rate)` in nanoseconds relative to a
single monotonic epoch. If it wakes late it offers every overdue request
immediately. It never resets the epoch or waits for a response. Each client
runs one request at a time and reuses a socket until the service closes
it after 1,000 requests. It retires an idle connection after ten seconds
before its next request.

- `rows` follows the `columns` array in planned order. Each row has the
  scheduled deadline, scheduler release, client issue and response end
  in integer nanoseconds relative to `epoch_ns`, client number, outcome
  and acknowledged note ID. The HTTP interval includes connection setup
  if needed and ends after reading the body. Timed successful calls exclude
  JSON response validation.
- `summary.release_lag` measures scheduler wakeup lag. `overdue` counts
  releases at least one interval late. `dispatch_lag` includes waiting
  for a client. Check both distributions before attributing stalls to
  the service. Host contention and timer coalescing can bunch arrivals.
- `summary.scheduled` includes scheduler and queue delays.
  `summary.issued_latency` starts at HTTP issue. Both describe successful
  writes and use nearest-rank P99 and P99.9. At 12,000 successes only
  twelve observations lie above the P99.9 rank. `goodput_rps` divides
  successes by the larger of the offered duration and time to drain.
- The waiting queue holds `--backlog` entries, defaulting to four per
  client. A full queue records a drop. Faults and drops count against
  `error_fraction`. Requests are never retried. On a completed trial
  `offered = completed + faults + dropped`. After timing, one health
  probe per drop plus a final probe drains the service request budget.
  The driver checks every acknowledgment against SQLite IDs, text and
  revisions after shutdown. It also checks the sequence and integrity.
- A drop fails the command by default. `--allow-drops` permits an exploratory
  overload run or replay with `complete` and `verified` both false. The remaining
  replies and database must still pass verification. Transport, content
  and storage failures always fail the command. Keep failure reports.
- Optional `sqlite_trace` includes warmup. The first isolated insert
  checks that native and client clocks agree. `overlap_ns` lists one value
  per arrival for each retained SQL category, with commits and explicit
  checkpoints counted separately. Each value is the duration of the union
  of retained intervals intersecting the issued HTTP request. The server
  retains only its 32 slowest calls per category. Zero overlap cannot rule
  out a storage delay. An overlapping call can belong to another request.
- `--verify` checks the driver and source hashes, reconstructs the schedule,
  accounting, percentiles and optional SQL overlap and checks the compiler
  digest if supplied. It cannot independently recover the original HTTP
  responses or database. Check `complete` and `verified` for dropped trials.

## Optional timing gates

Set latency budgets in milliseconds when measuring or replaying. The
example limits below illustrate the syntax. Choose limits for your own
service and target machine.

```sh
python3 -B benchmarks/store_arrivals.py --verify target/arrivals.json \
  --max-p99-ms 20 --max-p999-ms 50 --max-dispatch-p99-ms 3
```

The first two limits apply to scheduled arrival through response. The
third limits scheduled arrival through issue. Limits must be finite and
positive. A value equal to its limit passes. Any missing metric, dropped
arrival or request fault fails an enabled gate, including with
`--allow-drops`. The report stores `timing_gate.limits`, `failures` and
`passed` separately from correctness and completeness. Without limits
`passed` is null. A missed budget preserves the report and fails the
command. Replay enforces both recorded limits and any additional limits
without modifying the original file.

Replay also checks any explicitly supplied rate, duration, client count,
slot count, worker count, backlog, trace or maintenance flag against
the recorded settings.
