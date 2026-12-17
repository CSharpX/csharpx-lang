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

## Test the intended database volume

Pass `--database-dir PATH` to use a new private subdirectory of an
existing local directory for each database and its SQLite sidecars. The
build, working directory, stdout, stderr and GC profiles stay in the
original temporary workspace. The runner cleans up the private directory
when it exits normally or catches an error. Reports identify the choice
and a local Windows drive letter where available. They omit the data path.

Set `--max-write-p99-ms` and `--max-write-p999-ms` to enforce finite,
positive budgets on the histogram upper bounds for successful writes.
The driver checks every timed GC mode after checking persistence and
restart. A miss fails the command and keeps the report. Summary passes
are excluded and `--profile-load` cannot be combined with timing gates.
See [storage validation](../../docs/latency.md#validate-the-data-volume)
for examples and limitations.

## Watch a long run

Use separate, fresh file paths for progress and final results. The following
example starts one 30-minute workload per GC mode. Check the progress file
from a second terminal while it runs.

```sh
python3 -B benchmarks/backend_soak.py --seconds 1800 --summary --max-wal-mib 32 --deadline-seconds 7200 --progress target/backend-status.json --output target/backend-checked.json
```

`--progress` publishes a single JSON snapshot with `state`, `phase` and
elapsed seconds. A new native workload resets its mode, wave counters and
latest sample. `checked_requests` excludes warmup, seed and probe traffic.
The independent short summary records its own counters. During a full
load, the runner publishes after each resource sample. When samples are
far apart, it refreshes counts at the first completed wave after ten seconds,
including during warmup. `sample.seconds` identifies the most recent resource
observation in the current process.

Use a local filesystem that supports hard links and atomic replacement.
The first snapshot requires an unused name. Later snapshots replace the
previous file from the same directory. Close the file after each read.
An interrupted process can leave a last complete snapshot marked `running`.
Check the runner exit status and require `verified: true` in the final report.
A snapshot is neither a resumable checkpoint nor a certification of success.

`--deadline-seconds` sets a wall clock limit separately for each native
server process from launch through exit, including warmup, idle and drain.
The runner terminates an overdue child and reports a `deadline` failure.
Allow margin for slow waves. Compilation and the full sequence of processes
have separate lifetimes. The default leaves this extra limit disabled.

## Profile all load waves

Use a separate diagnostic pass to collect a [GC summary](../../docs/gc-profile.md)
covering the entire paced workload. This example sets a shared 8 KiB
small-object cache limit across heaps.

```sh
python3 -B benchmarks/backend_soak.py --seconds 120 --profile-load --process-reuse-bytes 8192 --progress target/profile-status.json --output target/backend-profile.json
```

Each full profile record has `profiled: true`, `workload: "profile-load"`,
`diagnostic_load`, `profile_bytes` and `gc_summary`. The same restart,
resource, database and response checks still run. Profiling changes runtime
costs. Collect baseline timings separately. The CLI rejects combining
`--profile-load` with `--summary` or either latency or throughput gate.

The runner clears inherited `CSXX_*` variables for the service. Use
`--process-reuse-bytes` to set `CSXX_GC_PROCESS_REUSE_BYTES` explicitly
between 0 and 16,777,216. This setting affects the whole service for both
plain and profiled runs. Verification of the effective limit, aggregate
peak and zero outstanding reservations at exit requires a summary from a
compiler with this option. Stress GC forces the effective limit to zero.
Live allocations, the byte pool and process RSS have different scopes.

Add `--check-sqlite-profile` to `--profile-load` or `--summary` on 0.28+
to require a matching `gc_summary.sqlite`. Every group records `calls`,
`cache_hits`, `total_ns` and a `duration_ns` histogram with an exact
maximum. Groups cover SELECT, data modifications, BEGIN, COMMIT, savepoint
operations and other SQL. They use the first uppercase keyword. Durations
include time spent in the native command bridge, including lock waits
and storage synchronization. They exclude waiting for the actor to run,
opening connections and preparing the HTTP reply. Threads can overlap.
The profile contains no SQL, bound values or file names.

The check counts five mutations and four reads per client per wave,
including conflicts and the shared survivor check. It includes warmup and
one seed insert. Each group must have one BEGIN, one COMMIT and two
savepoint commands per additional mutation. The check verifies one cache
miss per distinct eligible template in this fixed workload. SQL counters
span the profiled process only. The separate `--summary` processes run
eight waves and have no timing windows.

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

Full runs record logical file sizes in `disk.db_bytes` and `disk.wal_bytes`
while the server is live. Each includes the initial size, peak, growth
above the initial size and idle size before shutdown. An absent SQLite
write-ahead log counts as zero. `--max-wal-mib` adds a positive MiB limit
and checks the WAL after every wave, including warmup and short summaries.
The first observed excess fails the run with category `wal`. A file can
shrink or disappear during checkpointing. These observations exclude the
shared-memory file and filesystem allocation overhead. A limit on sampled
WAL size cannot enforce a disk quota.

## Latency windows

Since 0.28 each full process records `windows` aligned with the resource
sample wave numbers. At most 600 windows cover every measured wave,
including the final partial interval. No window or slow request is
discarded. Window numbers exclude warmup. The driver verifies total
request and late-wave counts, requests over 100 ms and the maximum
against the whole run. Use the whole histogram for overall percentiles.
Percentiles from individual windows cannot be averaged to recover them.

| Field | Interpretation |
| --- | --- |
| `first_wave`, `last_wave` | Inclusive one-based range. |
| `seconds` | Wall time including sampling, status publication and pacing through the final sleep. |
| `work_seconds`, `max_work_seconds`, `slow_waves` | Sum, maximum and over-budget count at the existing late-wave check, before sampling and sleep. |
| `client_cpu_ns` | Total driver process CPU time across threads. Excludes the native server process. |
| `max_dispatch_us`, `max_start_skew_us` | Largest wave dispatch to first HTTP start, and largest spread of initial starts within one wave. These include client scheduling, barrier and setup costs. |
| `max_client_gap_us` | Largest gap between a final response byte and the next request on one concurrent client, including validation and encoding. |
| `max_probe_gap_us` | Largest gap from the last concurrent response to the survivor request or from that response to the health request. |
| `requests`, `p99_us`, `max_us`, `over_100ms` | Count, upper bounds for nearest-rank P99 and maximum, and count strictly above 100 ms, for the window and each entry under `phases`. |

The concurrent phases follow the requests in order. Each client runs
`race`, `create`, `read`, `update`, `stale`, `delete`, `missing` and
`invalid`. Then `survivor` and `health` run once per wave. Gaps are outside
the measured HTTP intervals. CPU and wall times can overlap, and maxima
can come from different waves. Never subtract one maximum from another
to infer a server duration. See [StoreApi latency](../../docs/latency.md)
for the paired Windows comparison.

## Same-run SQLite timing

On 0.29+ add `--sqlite-tail` to a paced run. This includes a small amount
of instrumentation. Leave the option off for an uninstrumented comparison.

```sh
python3 -B benchmarks/backend_soak.py --seconds 120 --sqlite-tail --summary --check-sqlite-profile --output target/backend-tail.json
```

Each paced server retains the 32 longest native calls of each SQL kind
and emits them once at shutdown. The driver checks the process-wide
statement counts against the verified workload, including warmup and the
seed. The server and client share a monotonic clock on one host. Windows
uses QueryPerformanceCounter and Python's `perf_counter_ns`. Linux uses
`CLOCK_MONOTONIC`. On macOS both processes use `CLOCK_MONOTONIC_RAW`,
which includes sleep and avoids clock adjustments. Rebuild the compiler
before tracing with an updated driver. Combining different clock origins
invalidates cross-process comparisons. The driver requires the first BEGIN, write
and COMMIT to start inside the isolated seed request. A missing trace,
clock mismatch or measured foreground call outside a window fails verification.
The driver rejects overlapping writer transactions and accounts for the
possible sizes of groups omitted by the 32-interval limit.

The load report includes `p999_us` and a separate `writes` histogram for
acknowledged mutations. Each wave has one winning update plus one create,
update and delete per client. Conflicts and intentionally invalid requests
remain in aggregate statistics. All latency percentiles here are histogram
upper bounds.

With `--passive-checkpoint` the service also schedules background work.
An explicit checkpoint may span several measurement windows or run during
drain. The optional `checkpoint_overlap_ns` measures its intersection with
a window's slowest request separately. These intervals do not contribute
to foreground SQL overlap. For scheduled arrivals independent of response
time, use the [fixed-rate insert driver](../store-arrivals/README.md).

* `runs[].sqlite_tail.groups` contains `calls`, `total_ns`, `over_100ms` and
  `slowest` for each kind. Entries give `duration_ns` and `offset_ns` from
  dispatch of the first measured wave. Entries before measurement have
  negative offsets and a null `window_first_wave`. For a retained COMMIT,
  `writes` counts attempted mutations in that group, including conflicts.
  `before_commit_ns` spans BEGIN start through COMMIT start, including any
  intervening application work.
* Match `window_first_wave` to `windows[].first_wave`.
  `overlapping_phase_peaks` names the phases whose single longest HTTP
  request in that window overlaps this call. Other requests can overlap too.
* Each `windows[].sqlite_tail` gives the longest request's `peak_phase`,
  `request_offset_ns` and `request_ns`. The union of retained foreground SQL intervals
  clipped to that request gives `retained_overlap_ns`. This counts time in
  concurrent reads and writes once. `retained_commits` and `commit_overlap_ns`
  describe just the intersecting COMMIT calls.

Several overlapping commits can indicate queuing behind other writers.
A single slow commit can delay many replies. The overlap values give
lower bounds on time with native SQL activity during a request. The trace
cannot identify the owning request, measure mailbox wait or distinguish
disk synchronization from descheduling. Zero overlap can also mean that
the relevant calls fell outside the retained 32. Compare client gaps,
wave duration and the full latency distribution alongside these samples.

`profiled` only indicates GC profiling. The trace leaves GC profiling off
in the paced process. It skips restarts and the independent `--summary`
processes. Run `--profile-load` separately for the GC and statement
histograms. See [SQLite diagnostics](../../docs/sqlite.md#slow-call-diagnostics)
for the native format and collection limits.
