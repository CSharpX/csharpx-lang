# StoreApi latency under contention

The [0.26 CI run](https://github.com/CSharpX/csharpx-lang/actions/runs/49719437351)
at `bed63dc` checked the same 79,200 responses in each Windows GC mode.
All 1,200 waves per mode exceeded the 100 ms work budget. The client P99
bucket ended at 46 ms. Passing the correctness checks does not establish a
latency target. The runner stretches the workload when the service falls
behind. Inspect `slow_waves`, duration and client latency together.

## Windows variability in 0.27

Two Windows 2025 CI runs used the same StoreApi source, eight clients,
1,200 measured waves and 79,200 checked responses per mode. The aggregate
request histogram and resource samples show how much the tail varied.

| Run | GC | Load seconds | Late waves | P99 upper bound | Requests over 100 ms |
| --- | --- | ---: | ---: | ---: | ---: |
| [ab951e3](https://github.com/CSharpX/csharpx-lang/actions/runs/49789024418) | Normal | 121.484 | 2 | 14 ms | 0 |
| ab951e3 | Stress | 122.484 | 8 | 15 ms | 0 |
| [7804c70](https://github.com/CSharpX/csharpx-lang/actions/runs/49792557083) | Normal | 150.188 | 94 | 110 ms | 833 |
| 7804c70 | Stress | 121.297 | 0 | 9.094 ms | 0 |

In the slower normal run, sample intervals ending at waves 10 and 100
spanned 9.344 and 10.484 seconds. After wave 140 every ten-wave interval
took at most 1.09 seconds. These intervals include pacing and client work.
The old histogram cannot locate individual slow requests in time or show
whether SQL, networking, GC or the client caused them. Different runs
are unsuitable for attributing a change to a single component.

## Reducing work on the critical path

In 0.26 a mutation kept the writer permit until its result arrived. Every
successful mutation required its own SQLite commit. Readers opened and
closed a connection for each lookup. Storage synchronization, connection
setup and waiting behind earlier writers all contribute to end-to-end
latency. A request histogram alone cannot attribute stalls to one cause.

The [0.27 service](../examples/StoreApi/Notes.csxx) uses two bounded queues.
One private connection serves lookups and another serves writes. Handlers
reserve a reply in FIFO order before releasing admission. Each handler can
have at most one command outstanding. The input capacity covers all slots.
One buffered reply suffices because only the current sender can have
submitted a command without yet registering its read. A disconnected client
cannot give its reply to the next handler.

The writer starts a `BEGIN IMMEDIATE` transaction for the first complete
command. It consumes up to 15 more complete commands that are already
available. It never sleeps or suspends to fill a group. The original WAL
and synchronization settings stay in effect. This bounds group size while
allowing several mutations to share one commit. Waiting for other members
can add latency, particularly with few clients or fast storage. One slow
lookup can delay other lookups on the single reader.

- A busy timeout on the initial `BEGIN` affects the first command. Other
  queued commands still have their own opportunity to acquire the lock.
- A later mutation gets a savepoint. A rejected statement or silently
  skipped write rolls back to that savepoint. A stale revision or missing
  note returns the corresponding conflict or missing response.
- If a savepoint is lost, or the final commit fails, all members already
  consumed in that group get HTTP 503. Closing the handle discards any
  uncommitted work. Recovery opens a fresh connection. No operation gets
  replayed automatically. A failed or lost reply can still have an
  ambiguous outcome.
- Successful write replies are sent only after commit. Reads on the
  independent connection cannot observe provisional results.

In 0.28 both private connections enable a bounded
[statement cache](sqlite.md#reusing-prepared-statements). This removes
repeated preparation of short SQL templates. Commit order, transaction
group limits, savepoints, busy timeouts, WAL and synchronization settings
remain unchanged. The cache cannot remove a storage stall or scheduling
pause.

## Reproduce a paired comparison

Use a fresh checkout and output directory. Both variants use the same
compiler and routing sources. Only the StoreApi project comes from the baseline.
The native applications build with `--release --no-cache`. Use Git Bash
on Windows and replace `python3` with `python` if necessary.

```sh
cargo build --locked --release
cargo test --locked --test sqlite --test store_writer
mkdir -p target/latency/examples/CSharpX.Routing
git archive 7804c70 examples/StoreApi | tar -x -C target/latency
cp examples/CSharpX.Routing/*.csxx* target/latency/examples/CSharpX.Routing/
python3 -B benchmarks/store_compare.py --baseline target/latency --sqlite-samples 2 --output target/paired-8.json
python3 -B benchmarks/store_compare.py --baseline target/latency --clients 32 --slots 64 --records 1024 --output target/paired-32.json
python3 -B benchmarks/backend_soak.py --seconds 120 --summary --max-wal-mib 32 --output target/waves.json
python3 -B benchmarks/backend_soak.py --smoke --profile-load --check-sqlite-profile --output target/profile.json
```

The [paired driver](../benchmarks/store_compare.py) uses four workers,
fresh databases and persistent sockets. It alternates the order over 12
rounds. Each sample warms with eight requests per client and then times
2,048 or 4,096 operations. It checks every response, the final sequence,
the empty table and integrity. Compare medians of per-round percentiles.
This is a closed-loop CRUD workload. The separate [paced
driver](../benchmarks/backend-soak/README.md) also races a shared revision
and checks intentional error responses. Its timings include client
scheduling. CI hosts vary, so report their results separately.

With `--sqlite-samples 2`, two more alternating pairs run under the
summary profiler after all timing pairs. Each entry in
`variants.<name>.sqlite_profiles` contains native bridge durations and
cache hits for that process. The checks include warmup, so 512 timed
records and 16 warmup records must produce 528 reads and 1,584 data
modifications. Compare equal-count read and write groups, and separately
inspect the number and duration of commits. Commit counts can vary with
batching. The driver excludes all profiled processes from timing medians.

On pushes to main the Windows job checks out only StoreApi from `7804c70`,
adds the current routing library and builds both programs with the same
compiler. The `store-paired-windows` artifact retains all 12 alternating
pairs for eight clients. Inspect `paired_p99_ms.candidate_minus_baseline`
and each sample's `methods`, `max_ms` and `over_100ms` alongside the
medians. Negative paired differences mean a lower candidate P99.
Treat these as same-run application comparisons.
Runner load, scheduling and disk behavior still vary. A noisy throughput
or P99 estimate does not replace correctness and durability checks.

## Investigating a slow window

Open the `backend-soak-windows-2025` artifact. In PowerShell, inspect the
largest request delays in each GC mode.

```powershell
$report = Get-Content -Raw backend-soak.json | ConvertFrom-Json
foreach ($run in ($report.runs | Where-Object workload -eq 'load')) {
    $run.mode
    $run.windows | Sort-Object max_us -Descending | Select-Object -First 5
}
```

Compare `max_start_skew_us` and `max_client_gap_us` against the slow
phases. The malformed POST and health probe bypass SQL, but the probe
runs after concurrent requests finish. A long gap outside a request
contributes to wave time without entering that request's latency. Inspect
the separate `backend-profile.json` for SQL duration histograms and
statement reuse. The profile covers another process, including warmup.
Its counters cannot identify the SQL time of a particular request in
the timing run. See [the field definitions](../benchmarks/backend-soak/README.md#latency-windows).

The [regression fixture](../tests/native/store_writer.csxx) preloads 35
mutations to exercise the grouping bound independently of worker scheduling.
It forces statement failures, silently skipped writes with trigger side
effects, a deferred constraint failure at commit and loss of a transaction.
The service verifier also checks that an unreadable row cannot poison the
next reader or return another caller's data.
