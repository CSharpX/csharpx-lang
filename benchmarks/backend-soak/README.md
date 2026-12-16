# Native backend endurance test

[The runner](../backend_soak.py) builds [StoreApi](../../examples/StoreApi/README.md)
and its routing library in a temporary directory using `csxx build --release`.
Each GC mode gets a fresh SQLite WAL database and one long-lived native
process. A second process reads the committed state after a clean shutdown.
Traffic stays on IPv4 loopback. The driver uses only the Python standard library.

## Run

From the repository root, use a release compiler and a fresh report path.
The default compiler is `target/release/csxx`. On Windows use `python` and
`target/release/csxx.exe`. Pass `--compiler PATH` to select a different SDK.

```sh
python3 -B benchmarks/test_backend_soak.py
python3 -B benchmarks/backend_soak.py --smoke --summary --output target/backend-smoke.json
```

The CI smoke uses four clients, one second of warmup and two measured
seconds at four waves per second, for 272 measured requests per GC mode.
Use the longer runs to investigate growth over time.

```sh
python3 -B benchmarks/backend_soak.py --seconds 120 --clients 8 --workers 4 --waves-per-second 10 --gc both --summary --output target/backend-120.json
python3 -B benchmarks/backend_soak.py --seconds 1800 --clients 8 --workers 4 --waves-per-second 10 --gc both --summary --output target/backend-1800.json
```

These runs check 79,200 and 1,188,000 measured requests **per mode**,
respectively. Allow extra time for compilation, warmup, draining, restart
and the separate GC summary. `--gc both` runs normal GC followed by stress GC.
For a 0.25 baseline omit `--summary`. For comparisons keep the sources,
host, client count, worker count, listener slots and pacing identical.

## Workload and failure conditions

* One client creates a shared note. A barrier releases all writers against
  the same revision in every wave. Exactly one update must commit. Every
  other update must return 409 and the subsequent read must match the winner.
* Each client also creates a private note containing Unicode, reads it,
  updates it, attempts a stale deletion, deletes the correct revision and
  checks that a subsequent read returns 404. A malformed POST must return
  400. The driver checks all IDs, response bodies and statuses, then checks
  the shared note and `/health`. Each wave has `8 × clients + 2` requests.
* Each client reuses its connection across waves. StoreApi closes it on
  request 1,000. Unexpected disconnects, timeouts, wrong content and 503
  responses fail the run without retries. There are 32 listener slots and
  four workers by default. SQLite writes serialize and may occupy workers.
* After the clients close, an idle sample precedes the last health request.
  The server must close the last connection and exit successfully within
  20 seconds after its exact request budget. The driver checks the surviving
  revision through a restart, then runs SQLite `PRAGMA integrity_check` and
  verifies every remaining row and the auto-increment sequence.
* Each main run must collect and reclaim memory. `--summary` adds an
  independent eight-wave process for each selected mode on 0.26 and later.
  This pass checks schema 2, zero per-event records, a 64 KiB report limit,
  byte conservation across task heaps, reuse bounds, and pause and
  safepoint-wait histograms. Its GC counters describe that short run only.

## Interpret the report

A successful JSON report has `verified: true`, workload settings, host and
compiler versions, SHA-256 hashes and one entry per process workload under
`runs`. A validation failure exits nonzero with `verified: false`, a failure
category, message and the available partial results.

For `profiled: false`, `load` excludes startup, warmup, idle time and restart.
The driver waits for each wave to finish and paces the next start without
catch-up bursts. A slow backend extends elapsed time. `requests_per_second`
counts all checked replies, including expected 400, 404 and 409 responses.
`success_per_second` counts just 2xx replies. Both include pacing, validation
and sampling overhead. `slow_waves` counts waves whose work exceeded one
period. These rates describe sustained closed-loop traffic. Use
[the scheduled listener benchmark](../listener_capacity.py) to study overload.

Latency spans the HTTP request through the final response byte, including
any connection setup. `latency_upper_us` stores pairs of upper bounds and
counts. The nearest-rank p50, p95 and p99 round up to microseconds through
10 ms and milliseconds above that. Set `--max-p99-ms` or
`--min-requests-per-second` to enforce host-specific targets.

The driver samples server RSS and open file descriptors (process handles
on Windows) at startup, after warmup, at wave boundaries and after the idle
period. There are at most 600 load samples. The default gates are 128 MiB
absolute sampled RSS, 24 MiB growth and 32 additional handles. Growth is
the largest rolling three-sample median or idle value above the initial
three-sample steady-state median. Adjust the gates with `--max-rss-mib`,
`--max-growth-mib` and `--max-handle-growth`. `gc_stats` records the main heap
at exit. It does not measure process RSS or aggregate all task heaps.

Sampling can miss short peaks. This local test covers bounded data, orderly
shutdown and restart. It cannot establish leak freedom, crash durability,
public network safety or production capacity.
