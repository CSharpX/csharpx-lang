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

Since 0.27 the [service](../examples/StoreApi/Notes.csxx) uses two bounded queues.
One private connection serves lookups and another serves writes. Handlers
reserve a reply in FIFO order before releasing admission. Each handler can
have at most one command outstanding. The input capacity covers all slots.
One buffered reply suffices because only the current sender can have
submitted a command without yet registering its read. A disconnected client
cannot give its reply to the next handler.

In 0.27 and 0.28 the writer starts a `BEGIN IMMEDIATE` transaction for
the first complete command. It consumes up to 15 more complete commands
already available. It never sleeps or suspends to fill a group. The original WAL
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

## What the 0.28 Windows run established

[Run 49817860304](https://github.com/CSharpX/csharpx-lang/actions/runs/49817860304)
compared the 0.27 and 0.28 applications with the 0.28 compiler and router.
The eight-client closed-loop test recorded 24,576 timed requests per
variant over 12 pairs. The median per-round P99 fell from 18.747 to
18.299 ms. The candidate had a lower P99 in seven pairs. The median
paired change was −0.989 ms, with a sign interval of −17.169 to +8.588 ms
using the method below. These results leave the direction uncertain.

The 0.28 application had zero requests over 100 ms in those timing pairs.
Its two separate SQL profiles measured 396 and 395 commits for 1,584
mutations each, with 2.124 and 2.136 seconds spent in commit calls per
process. The paced workload on the same job saw 19 requests over 100 ms
in **each** GC mode out of 79,200 requests per mode. The P99 histogram
bounds were 25 ms in normal mode and 26 ms in stress mode. Both workloads
matter when assessing a change to grouping.

## Adaptive grouping in 0.29

The StoreApi writer times commits that actually changed the database.
It waits for 16 samples before considering a delay. At least 12 of the
latest 16 must have taken 3 ms or longer. Transactions with no changes
do not contribute a timing sample.

The writer can request one 2 ms delay before `BEGIN` to let more
producers enqueue changes. It skips this delay when at least 12 commands
are ready or a group of 12 or more finished within the past 50 ms.
Otherwise it needs at least two complete commands or a multi-command
commit within the past 50 ms. Each group has at most 16 commands.
A singleton commit clears that recent activity hint. If the timer is
rejected or resumption takes at least 4 ms, the writer skips the delay
for the next 64 turns.
Scheduling can stretch a requested delay. Compare commit counts and
read and write tails separately to see what the extra wait costs.
The writer never waits for more commands inside a transaction.

## Windows observations during 0.29 development

[Run A](https://github.com/CSharpX/csharpx-lang/actions/runs/49846029842)
and [run B](https://github.com/CSharpX/csharpx-lang/actions/runs/49849541422)
were followed by [run C](https://github.com/CSharpX/csharpx-lang/actions/runs/49857145198).
All three used identical compiler, runtime and StoreApi sources on separate
Windows runners. These runs tested an **earlier** policy that could wait
after two slow commits. Run A lost its Apple Silicon job while waiting for
a runner. The Windows job passed in all three runs. Each row below
compares the 0.28 StoreApi with the candidate built by the same 0.29
compiler on the same host.

| Run | Clients | Median requests/s | Median round P99 (ms) | Pooled P99 (ms) | Lower candidate P99 |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 8 | 1,228 → 1,451 | 12.09 → 10.84 | 12.17 → 28.63 | 8 of 12 |
| A | 32 | 4,544 → 4,633 | 14.83 → 16.00 | 14.44 → 16.44 | 5 of 12 |
| B | 8 | 1,341 → 1,280 | 17.94 → 16.31 | 18.50 → 16.64 | 10 of 12 |
| B | 32 | 3,290 → 3,247 | 24.06 → 23.57 | 23.76 → 23.76 | 5 of 12 |
| C | 8 | 2,041 → 2,028 | 8.16 → 9.33 | 8.24 → 9.11 | 1 of 12 |
| C | 32 | 7,071 → 7,143 | 9.83 → 10.12 | 10.08 → 10.22 | 6 of 12 |

At eight clients, rounds 9 and 10 in A had candidate P99s of 35.67 and
29.71 ms. Reporting only the median would hide the pooled regression.
Only the eight-client comparison in B had a paired median interval
entirely below zero (−4.076 to −0.076 ms). The 32-client change remains
inconclusive. Throughput also fell on both loads in B.

In C the eight-client paired median increased by 1.008 ms, with an
interval of 0.698 to 1.505 ms. The two separate candidate profiles
averaged 2.65 ms per commit. The paced trial also recorded a 612 ms
request overlapping a 608 ms commit. The rolling window above is intended
to ignore isolated slow commits on faster storage. It cannot cap the
time spent inside a durable commit.

The paced run in B checked 79,200 responses per GC mode and application.
Normal P99 stayed at a histogram upper bound of 18 ms. Forced-GC P99
rose from 17 to 19 ms. Requests over 100 ms fell from eight to zero in
each mode. Commit counts including seed and warmup fell from 16,330 to
8,623 and from 16,497 to 9,535. The sequential run order and changing
storage load limit what we can attribute to grouping.

In A, the paced candidate still had 23 normal and 117 forced-GC requests
over 100 ms. Its 1,157 ms peak overlapped a 1,154 ms commit. Twelve of
the fourteen forced-GC commits over 100 ms clustered around seconds
43–48. The intervals include any time the OS descheduled the writer.
This does not isolate disk, checkpoint or scheduler costs. Windows tail
latency remains an open production gate. Keep commit-before-reply and
reproduce on the target storage under the intended request mix.

## Reproduce a paired comparison

Start from the candidate checkout with the 0.28 commit available locally.
Use a fresh baseline directory and output files. Both variants use the
same compiler, routing sources and `--release --no-cache` flags. Only the
StoreApi project comes from the baseline. Use Git Bash on Windows and
replace `python3` with `python` if necessary.

```sh
cargo build --locked --release
cargo test --locked --test sqlite --test store_writer
python3 -B benchmarks/test_store_compare.py
mkdir -p target/latency/examples/CSharpX.Routing
git archive 345729d56dae1ed51b44c3b73cae6020f18134bb examples/StoreApi | tar -x -C target/latency
cp examples/CSharpX.Routing/*.csxx* target/latency/examples/CSharpX.Routing/
python3 -B benchmarks/store_compare.py --baseline target/latency --clients 8 --slots 32 --records 512 --rounds 12 --sqlite-samples 2 --output target/paired-8.json
python3 -B benchmarks/store_compare.py --baseline target/latency --clients 32 --slots 64 --records 1024 --rounds 12 --sqlite-samples 2 --output target/paired-32.json
python3 -B benchmarks/store_compare.py --baseline target/latency --verify target/paired-8.json
python3 -B benchmarks/store_compare.py --baseline target/latency --verify target/paired-32.json
python3 -B benchmarks/backend_soak.py --seconds 120 --summary --sqlite-tail --max-wal-mib 32 --output target/waves.json
python3 -B benchmarks/backend_soak.py --smoke --profile-load --check-sqlite-profile --output target/profile.json
```

The [paired driver](../benchmarks/store_compare.py) uses four workers,
fresh processes and databases, and persistent sockets. It alternates which
application starts first. Each process warms with eight requests per
client before timing 2,048 or 4,096 operations. The driver verifies every
response, the final sequence, the empty table and database integrity.
Clients wait for replies before sending the next request. The separate
[paced driver](../benchmarks/backend-soak/README.md) also races a shared
revision and checks intentional errors. Both include client scheduling.

### Read a paired report

The Windows job on main compares StoreApi at `345729d` with the candidate
at both client counts. In the `store-paired-windows` artifact, inspect
`store-paired-8.json` and `store-paired-32.json` separately.

The Windows job also runs the paced workload on the baseline project.
Compare `store-paced-baseline.json` against `backend-soak.json` from the
**same job** for the same GC mode. To repeat from the checkout above,
run the command below, then repeat with a fresh output and no
`--store-project` to measure the candidate.

```sh
python3 -B benchmarks/backend_soak.py --compiler target/release/csxx \
  --store-project target/latency/examples/StoreApi --seconds 120 --sqlite-tail \
  --max-wal-mib 32 --deadline-seconds 780 --output target/store-paced-baseline.json
```

Both processes use the current compiler, routing sources and SQL interval
recorder. CI measures the candidate first. The paced runs are sequential,
so a change in host load or disk latency can affect either side. The
alternating pairs above provide a separate check for order effects.

- `variants.<name>.samples[].latency_ns` holds measured request times by
  HTTP method. `pooled` combines all timing rounds and reports nearest-rank
  P95, P99 and P99.9, maximum latency and the count strictly over 100 ms.
  `medians` gives equal weight to each round's statistics.
- `paired_p99_ms.candidate_minus_baseline` subtracts the baseline P99
  within each round. Negative changes favor the candidate. The median of
  these changes can differ from the difference of the two variant medians.
  Inspect `by_first_ms` for order effects and `methods` for regressions
  hidden by the combined percentile.
- `median_interval_95` uses whole pairs as observations. For 12 independent
  pairs with a common median, the third and tenth ordered changes give
  96.14% sign coverage, the tightest symmetric interval with at least 95%.
  Fewer than six pairs yield `null`. Shared runner stalls can correlate
  pairs, so the nominal coverage may overstate precision.

With `--sqlite-samples 2`, two additional pairs run under the summary
profiler after all timing pairs. `sqlite_profiles` contains native bridge
durations and cache hits. Each process includes warmup, so 512 timed
records and 16 warmup records produce 528 reads and 1,584 mutations.
The driver checks transaction and savepoint counts. `sqlite_summary`
combines commits, writes per commit and commit durations across the
profiles. Profiled processes contribute no samples to the latency results.

Schema 2 reports support offline `--verify` with the matching source
trees. It checks driver, source and input hashes, pairing and counts, then
reconstructs statistics from integer timings and SQL profiles. Pass
`--compiler` to also check the original compiler file. Replay cannot
validate the original network responses or recover deleted binaries.
A same-run application comparison cannot measure the effect of compiler
or runtime changes shared by both variants. Keep correctness and
durability checks separate.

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
the timing run.

With [same-run SQLite timing](../benchmarks/backend-soak/README.md#same-run-sqlite-timing),
compare `windows[].sqlite_tail` with `sqlite_tail.groups.commit.slowest`
in each load run. A long commit overlapping a request peak is a lead for
investigation. Only the 32 slowest intervals per SQL category survive,
including startup and warmup. Overlap is a lower bound and cannot identify
which transaction served a request or how long that request queued.

The [regression fixture](../tests/native/store_writer.csxx) preloads 35
mutations to exercise the grouping bound independently of worker scheduling.
It forces statement failures, silently skipped writes with trigger side
effects, a deferred constraint failure at commit and loss of a transaction.
The service verifier also checks that an unreadable row cannot poison the
next reader or return another caller's data.
