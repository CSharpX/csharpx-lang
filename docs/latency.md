# StoreApi latency under contention

## Testing queue draining in 0.34

One Windows 11 trial on a persistent volume with `csxx 0.33.0-alpha.1`
compared the default writer (A) with guarded bursts (D) in A-D-D-A
order. Each arm completed 144,000 scheduled writes at 1,200/s with 32
clients, 64 slots and four workers. D used fewer commits. All four runs
exceeded the fixed-arrival limit of 120 queued requests.

| Arm in order | Commits | Scheduled P99.9 (ms) | Dispatch lag P99.9 (ms) | Peak queue |
| --- | ---: | ---: | ---: | ---: |
| A | 38,234 | 116.687 | 89.837 | 146 |
| D | 30,110 | 110.335 | 83.132 | 137 |
| D | 29,610 | 145.935 | 134.949 | 213 |
| A | 38,205 | 156.325 | 130.455 | 227 |

At every peak all 32 clients had requests in flight. The table measures
requests awaiting issue on the client. It cannot isolate writer queue
length, disk latency or scheduling delay. Percentiles in different
columns can represent different requests. This single period is
diagnostic and cannot qualify a default change.

[Policy E](../examples/StoreApi/README.md#experimental-queue-draining)
tests whether draining existing work sooner can help. A preloaded group
of 16 needs one channel count inside the transaction in place of 15.
The usual pre-transaction delay is eligible only for up to three ready
commands when the current command and any peeked next ID are inserts; a
solitary insert still requires an active burst within 50 ms. The writer
also skips it after slow or failed transactions. These changes can
increase the number of commits.
They cannot bound the latency of an individual WAL sync.

Use the [paired protocol for E](../benchmarks/store-arrivals/burst-window/README.md#queue-draining)
on a persistent Windows volume. Keep the default until the fixed-rate
and mixed CRUD gates, WAL recovery, resource limits and repeat periods
pass. A short loopback replay checks the harness only.

### First physical comparison of the default and policy E

These diagnostic runs used the 0.34 StoreApi sources and the same
0.33.0-alpha.1 Windows compiler in both arms. The host ran Windows 11
Pro for Workstations build 26300 on a Core Ultra X7 358H. The database
was on NTFS on a YMTC PC411-1TB-D NVMe drive. A loopback client shared
the host with the server. Each trial used a fresh database, four workers,
64 slots, 32 clients and 120 seconds of scheduled POST requests. The
order was A-E-E-A at 1,200/s and E-A-A-E at 400/s. A uses the default.
All 768,000 offers completed with zero drops. Validation covered the
schedule, reply IDs, persisted data and the recorded database audit.

| Writes/s | Arm | Scheduled P99 ms | P99.9 ms | Worst pending queue | Commits |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1,200 | A | 17.141 | 209.976 | 329 | 78,016 |
| 1,200 | E | 11.444 | 48.412 | 79 | 78,075 |
| 400 | A | 14.456 | 133.508 | 55 | 75,411 |
| 400 | E | 18.127 | 96.310 | 65 | 76,493 |

Percentiles pool individual requests within each arm. Both high-rate E
runs passed the individual budgets with peaks of 79 and 54. The longest
traced SQL COMMIT in each of the four high-rate runs took 212.34, 8.96,
64.07 and 295.97 ms in order. The much shorter worst COMMIT durations
coincided with the smaller E peaks. These times include scheduling and
other SQLite work. The runs do not isolate a device improvement.

At 400/s E increased P99 by 25.4%, exceeding the 10% guard. In the
separate mixed traffic experiment with 12 pairs per client count, write
P99.9 fell 12.4% at eight clients and 3.3% at 32 clients. GET P99.9
rose 6.4% at 32 clients. All eight mixed comparisons stayed within the
guard. The candidate also passed short recovery and persistence checks
with normal and stress GC. This series alone does not qualify E for
default use. The [two-period plan](../benchmarks/store-arrivals/paired.md)
requires separate runs in a prescribed order.

A separate [VFS probe](../benchmarks/store-arrivals/burst-window/README.md#observe-actual-activation)
recorded four 30-second runs at 1,200/s. The last column sums all WAL
sync calls within a single COMMIT, then takes the largest such sum.
Each trial had 20 database sync calls and 40 commits with multiple
WAL syncs. All 144,000 inserts completed.

| Arm in order | 2 ms timer requests | Commits | WAL sync calls | Largest WAL sum ms |
| --- | ---: | ---: | ---: | ---: |
| A | 6 | 9,672 | 9,712 | 72.089 |
| E | 3 | 9,726 | 9,766 | 16.342 |
| E | 2 | 9,717 | 9,757 | 77.350 |
| A | 15 | 9,771 | 9,811 | 12.557 |

Fewer timer requests did not consistently shorten the slowest WAL
sync interval or reduce the number of syncs. Keep these instrumented
traces separate from the fixed-rate timing verdict.

## Testing guarded insert bursts in 0.33

The [optional burst policy](../examples/StoreApi/README.md#experimental-insert-bursts)
targets a short queue of inserts on a busy volume. The default stays
unchanged. Earlier Windows trials saw fewer WAL syncs with longer waits
and still missed [queue and low-rate tail budgets](windows-store-030.md#rate-sensitive-writer-follow-up).
The [0.33 comparison](../benchmarks/store-arrivals/burst-window/README.md)
adds a separate diagnostic showing whether the extra 1 ms timer was
actually requested. Judge latency on uninstrumented builds. Keep the
fixed-rate, mixed GET and write, restart and resource checks separate.

## Diagnosing GET latency in 0.32

The [Windows 0.31 run](https://github.com/CSharpX/csharpx-lang/actions/runs/50508159063)
measured pooled GET P99.9 of 2.118 ms at eight clients and 4.181 ms at
32 clients. The corresponding 0.28 application measured 1.549 and
3.249 ms. Of the 13 and 37 candidate requests at or above those ranks,
zero overlapped retained SELECT calls for at least half their duration.
Five and zero respectively overlapped retained COMMIT calls that much.
The trace omits shorter calls. Scheduling, queueing, networking and
client delays also contribute to the observed time.

Use the paired reports and matching source trees from one run.
[The overlap tool](../benchmarks/store_commit_overlap.py) replays the
same integrity checks as the CRUD gate. It leaves the write section in
`results` and records GET statistics under `get_results`.

```powershell
python -B benchmarks/store_commit_overlap.py --baseline target/store-baseline --output target/store-commit-overlap.json target/store-paired-8.json target/store-paired-32.json
```

Each arm uses its own pooled GET P99.9, including ties. For each request,
`read_overlap_50` and `commit_overlap_50` count whether the union of
retained calls of that kind covers at least half the request interval.
The tool excludes warmup and clips each call to the request boundaries.
Counts are independent lower bounds. A read and a commit can overlap
each other. Time overlap alone cannot identify which query served a GET.

The [direct reply path](routing.md#waiting-for-a-string-reply) saves an
async job that used to forward each successful lookup. A local macOS
arm64 development run compared the 0.31 application at `49ed959` to
the new application with the same 0.32 development compiler, router and
four workers. Both used the FULL synchronization minimum. The paired
driver alternated 12 rounds with `--sqlite-tail --sqlite-samples 2`,
1,024 records and 32 slots at eight clients, then 3,072 records and
64 slots at 32 clients. Times below are pooled milliseconds.

| Clients | Metric | 0.31 | Direct reply |
| ---: | --- | ---: | ---: |
| 8 | GET P99 / P99.9 | 1.339 / 2.245 | 1.282 / 1.849 |
| 8 | Write P99 / P99.9 | 2.131 / 16.467 | 2.062 / 15.671 |
| 32 | GET P99 / P99.9 | 3.603 / 5.667 | 3.748 / 6.201 |
| 32 | Write P99 / P99.9 | 9.531 / 22.150 | 9.650 / 31.001 |

The 32-client write P99.9 exceeded the 10% budget. Of 111 such tail
writes, 110 spent at least 90% of their duration overlapping a retained
COMMIT. The paired median GET P99.9 difference at 32 clients had an
interval spanning zero. These results leave the high-concurrency tail
open and require a Windows rerun. The writer, sync checks and commit
acknowledgement rules are unchanged.

## Evaluating the 0.30 writer experiment

The [append-window experiment](../benchmarks/store-arrivals/append-window/README.md)
changes admission before a transaction. Use the [two-period replay](../benchmarks/store-arrivals/paired.md)
to keep individual peak and recovery failures visible even if pooled
percentiles fall. Check both mixed read and write distributions separately.
The [WAL replay](../benchmarks/store-arrivals/wal-queue.md) can place a lower
bound on scheduled latency given an observed blocking sync. It cannot
predict the next stall on that volume. The [Windows measurements](windows-store-030.md) explain why the SDK still uses the default writer.

## Interpreting the 0.29.1 development changes

See the [Windows 11 measurements](windows-store-0291.md) for the first
comparison on a physical NVMe drive using the explicit synchronization
minimum. Both policies missed the fixed-rate gate. The default wait
rule remains in place. A [same-volume probe](windows-store-0291.md#independent-durable-file-alongside-wal-sync)
compares slow WAL syncs with another process. A separate
[grouping test](windows-store-0291.md#grouping-on-a-busy-volume)
measures the tradeoff between commit count and scheduled latency. An independent [writer allocation experiment](../benchmarks/store-arrivals/insert-buffer)
measures the cost of binding one INSERT argument.

The historical Windows measurements below predate the explicit FULL
minimum in [StoreApi](../examples/StoreApi/README.md). They used system
defaults. They cannot demonstrate a speedup for the experimental
`--steady-wait` mode. Compare wait policies using the same durable
configuration, host, volume and workload. Keep results from earlier
revisions separate when the writer's synchronization level is unknown.
The existing fixed-rate and paired drivers use the default wait policy.

[The offline CRUD gate](../benchmarks/store_crud_gate.py) accepts the
two standard paired reports from one trusted job. Supply the original
baseline root and run from the candidate checkout. The gate replays the
12 alternating pairs for each client count, verifies source and driver
hashes and checks that the traced intervals follow the recorded order.

```powershell
python -B benchmarks/store_crud_gate.py --baseline target/store-baseline --verdict target/crud-verdict.json target/store-paired-8.json target/store-paired-32.json
```

Each client count has four independent comparisons. GET P99, GET P99.9,
write P99 and write P99.9 must each be within 10% of the control or
faster. The gate uses pooled nearest ranks from original timings, with
no rounding before the comparison. Exit status 1 records a measured
regression. Status 2 indicates invalid inputs or an output error. Use a
fresh verdict path. A passing result cannot establish host identity,
physical storage durability or the fixed-rate write budget.

## Windows baseline in 0.26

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
are ready. It also skips the delay for 50 ms after a group of 12 or more.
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

[Run D](https://github.com/CSharpX/csharpx-lang/actions/runs/49862234236)
used the longer 16-sample history. The paired P99 intervals included
zero at both loads. At 32 clients, pooled CRUD P99 moved from 18.519 to
18.104 ms, while P99.9 rose from 30.033 to 67.023 ms. All 64 candidate
requests longer than 50 ms were writes split between rounds 3 and 10.
The original pairs did not trace SQL in those processes. The separate
paced runs showed zero requests above 100 ms in **both** variants and
a P99 upper bound of 12 ms in the baseline and 13 ms in the candidate
under both GC modes. Independent profiles cannot diagnose the two bursts.

## Checkpoint and wait experiments

[Two Windows jobs](https://github.com/CSharpX/csharpx-lang/actions/runs/49872356019)
tested four policies before exploring a 50 ms stall recovery rule. Each job
compared the default writer to the same source with
[passive checkpoints](../examples/StoreApi/README.md#optional-wal-maintenance)
in six alternating pairs with 32 clients. Each side recorded 55,296
successful writes per job in the timed CRUD rounds.

| Host | Policy | Pooled write P99 ms | Pooled write P99.9 ms | Writes over 50 ms |
| --- | --- | ---: | ---: | ---: |
| Forward | Default | 25.975 | 221.854 | 288 |
| Forward | Passive | 35.717 | 87.160 | 294 |
| Reverse | Default | 25.597 | 44.519 | 53 |
| Reverse | Passive | 24.302 | 42.721 | 15 |

All 650 writes above 50 ms overlapped retained COMMIT intervals for at
least half the issued request time. This is temporal overlap. The intervals
include time the OS spent running other threads. The two jobs show why
lower P99.9 alone is insufficient to enable maintenance by default.

Each job also tested 400 and 1,200 scheduled inserts per second with a
128-entry client backlog. In addition to the two policies above, one
variant waited 1 ms only when fewer than six commands were ready. Another
never waited to fill a group. At 400/s all policies completed all 10,000
offers per job. At 1,200/s some trials dropped writes.

| Policy | Forward drops / 14,400 | Reverse drops / 14,400 |
| --- | ---: | ---: |
| Default | 512 | 0 |
| Passive | 0 | 4,810 |
| Shorter wait | 111 | 0 |
| Immediate drain | 3,167 | 0 |

The runner order was reversed between hosts at each rate. Storage load
can change even during a single run. None of the policies sustained
1,200/s without drops on both hosts.

### Rejected change after a slow commit

[A second experiment](https://github.com/CSharpX/csharpx-lang/actions/runs/49874160816)
compared the same default (`256d88e`) with a policy that skipped the
optional wait for 50 ms after **any** commit taking at least 16 ms.
Both used the same 0.29 compiler and four workers. The table pools the
writes from eight alternating pairs per host at each concurrency, with
24,576 writes per side at eight clients and 73,728 at 32 clients.

| Host | Clients | Write P99 ms, default → experiment | Write P99.9 ms, default → experiment |
| --- | ---: | ---: | ---: |
| Forward | 8 | 171.717 → 257.394 | 317.024 → 611.302 |
| Reverse | 8 | 156.816 → 205.638 | 380.024 → 506.247 |
| Forward | 32 | 22.038 → 21.885 | 37.042 → 47.585 |
| Reverse | 32 | 19.422 → 20.853 | 36.656 → 38.935 |

Every paired median interval for these two percentiles included zero.
At eight clients the retained slow transactions sometimes alternated
between three and five writes or seven and one. A request could wait
through two expensive commits. Only the slowest 32 calls survive in
each profile, so these groups cannot estimate the overall batch mix.

Four 15-second insert pairs per host at 400/s all completed, but pooled
scheduled P99.9 moved from 35.865 to 73.930 ms on one host and from
102.114 to 75.219 ms on the other. At 1,200/s with a 128-entry backlog,
the experiment dropped 6,252 of 144,000 offers across both hosts, down
from 12,804. Both arms were incomplete. The lower drop count does not
justify suppressing grouping after every long flush.

### Consecutive small commits

[A third comparison](https://github.com/CSharpX/csharpx-lang/actions/runs/49877366843)
used the same development control and sample sizes on two new hosts. The
experiment allowed the 2 ms wait after two consecutive changed commits
of at least 16 ms if their sizes summed to fewer than 12 commands and
the next commit started within 5 ms of the preceding one finishing.
It suppressed waiting when the previous slow group and the new queue
together reached 12. The two jobs reversed the order of the concurrency
levels and the initial order of scheduled insert trials.

| Host | Load | Pooled P99 ms, default → experiment | Pooled P99.9 ms, default → experiment |
| --- | --- | ---: | ---: |
| Forward | 8 clients, CRUD writes | 52.004 → 96.787 | 163.394 → 492.229 |
| Reverse | 8 clients, CRUD writes | 190.005 → 205.768 | 462.358 → 587.709 |
| Forward | 32 clients, CRUD writes | 223.479 → 231.190 | 538.356 → 422.080 |
| Reverse | 32 clients, CRUD writes | 107.367 → 26.072 | 476.613 → 88.734 |
| Forward | 400 scheduled inserts/s | 23.671 → 65.514 | 40.582 → 94.418 |
| Reverse | 400 scheduled inserts/s | 20.782 → 63.181 | 37.395 → 98.183 |

The candidate had lower eight-client write P99.9 in 6 of 8 and 7 of 8
pairs, yet a worse pooled P99.9 on both hosts. All paired median
intervals for write P99 and P99.9 included zero. Both arms again dropped
inserts at 1,200/s, 607 for the control and 328 for the experiment across
144,000 offers per arm. The 32-client P99.9 results do not offset the
risk at lower concurrency. Neither recovery experiment is enabled.
The production gate still needs repeatable results on the intended
Windows storage with explicit budgets and no missing requests.

## Validate the data volume

The native service accepts a database filename. Latency depends on the
storage used for that file and its WAL. Test a writable local directory on
the intended deployment volume with spare capacity and isolated test data.
Confirm durability independently, including the behavior of the volume
after restart or host replacement. A fast temporary disk can lose data.

`backend_soak.py`, `store_arrivals.py` and `store_compare.py` accept
`--database-dir PATH`. The path must already exist. Only the test database
and sidecars move into a new private subdirectory. The executable, working
directory and service logs stay in the original temporary workspace.
The drivers remove their own subdirectories on exit. Existing files in
the parent are left alone. The paired driver uses the same volume for
both arms. Ordinary CI still measures the default location. The separate
placement smoke checks cleanup, sentinel files, restart and budget failure.

The following PowerShell examples assume a release compiler in `target`,
an existing local test directory and fresh report names. The example
limits illustrate the switches. Use the service's actual latency budgets.

```powershell
$data = 'E:\CSharpX-Bench'
python -B benchmarks/backend_soak.py --database-dir $data --gc both --seconds 120 --sqlite-tail --max-write-p99-ms 20 --max-write-p999-ms 50 --output target/paced-volume.json
python -B benchmarks/store_arrivals.py --database-dir $data --clients 32 --slots 64 --backlog 400 --rate 400 --seconds 30 --sqlite-tail --max-p99-ms 20 --max-p999-ms 50 --output target/fixed-volume.json
```

Inspect the exit status and keep the report for each invocation. A
failed write budget, missing response or incomplete arrival schedule
blocks acceptance. Repeat under representative sustained load. Compare
orders A/B/B/A and B/A/A/B on the same machine to expose drift. Hold the
binary, GC mode, clients, write mix, arrival rate and queue limits fixed.

The report's `database_location` contains `custom` and `drive`. The latter
is a Windows drive letter with a colon, or an empty string if unavailable.
It cannot identify a physical device or distinguish two paths on the same
drive. For fixed and paired replay, omit `--database-dir` when reviewing
a report on a different machine. Supplying it checks the recorded placement
metadata only. The drivers do not require access to old database files.

### Windows storage observations

An [initial placement experiment](https://github.com/CSharpX/csharpx-lang/actions/runs/49886031589)
failed the no-drop/no-fault assertion on the first system-volume trial on
both hosts. It stopped before writing complete counts. A
[follow-up experiment](https://github.com/CSharpX/csharpx-lang/actions/runs/49887123870)
preserved the counts and failed one job. Each host used one StoreApi binary
from `460c366` throughout. Each turn measured 15,000 successful paced
writes with normal GC followed by 8,000 scheduled inserts at 400/s.
The experiment also moved the working directory and service output
files. The current drivers keep those fixed.

| Windows volume | Scheduled drops / 32,000 | Paced P99.9 upper bounds across four turns | Longest paced COMMIT |
| --- | ---: | ---: | ---: |
| User temp (C) | 631 | 24–955 ms | 1,073.334 ms |
| Job temp (D) | 0 | 5.255–15 ms | 14.436 ms |

All 631 drops occurred on the first C turn of the reverse-order host.
The 400-entry client queue filled. All 7,369 acknowledged scheduled writes
and 32 warmups matched SQLite. Of the drops, 622 were released during
retained commits longer than 100 ms. The longest fixed-load commit took
1,016.598 ms. A separate thread polling every 10 ms never went longer
than 16.756 ms between polls in this turn. This observation cannot rule
out scheduling delays on an individual worker. Neither the volume letter
nor these two hosts establish the cause or a production latency bound.

## Fixed-rate writes

The [insert driver](../benchmarks/store-arrivals/README.md) offers requests
at predetermined times regardless of completions. It includes queueing
and scheduler delays in `summary.scheduled` and separately reports
`issued_latency` and `dispatch_lag`. The queue is bounded. Every arrival
has a result, including drops. The database must contain exactly the rows
acknowledged by the service, including one warmup per client.

On main, each Windows job runs the 0.28 application, candidate, candidate
and 0.28 application in that order at each of 400 writes/s for 30 seconds
and 1,200 writes/s for 15 seconds. Each uses four workers, 32 HTTP clients,
64 server slots and one second of pending queue capacity. The other SDK
hosts run the candidate at the lower rate. Each host also exercises the
optional passive checkpoint path at 400 writes/s for 11 seconds. With
at most 16 inserts per commit, 4,400 inserts cross the 256-commit trigger.
CI requires an observed checkpoint call. This checks integration and
cannot establish a latency improvement or verify WAL frame transfer.
Look for the `store-arrivals-<host>` artifacts. Pull requests run a short
smoke workload.

The 400 writes/s check rejects drops. At 1,200 writes/s the workload
is an overload probe. A dropped arrival marks that trial incomplete,
emits a warning and withholds the latency comparison from the CI summary.
HTTP faults, persistence errors and invalid replays fail CI at every rate.
A passing CI job cannot certify 1,200 writes/s. Machine-specific timing
budgets are optional. Set them on a dedicated runner before accepting a
deployment. Report both the worst trial and the full distribution. A
shared host may delay the client and service at the same time.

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
python3 -B benchmarks/store_compare.py --baseline target/latency --clients 8 --slots 32 --records 1024 --rounds 12 --sqlite-samples 2 --sqlite-tail --output target/paired-8.json
python3 -B benchmarks/store_compare.py --baseline target/latency --clients 32 --slots 64 --records 3072 --rounds 12 --sqlite-samples 2 --sqlite-tail --output target/paired-32.json
python3 -B benchmarks/store_compare.py --baseline target/latency --verify target/paired-8.json
python3 -B benchmarks/store_compare.py --baseline target/latency --verify target/paired-32.json
python3 -B benchmarks/backend_soak.py --seconds 120 --summary --sqlite-tail --max-wal-mib 32 --output target/waves.json
python3 -B benchmarks/backend_soak.py --smoke --profile-load --check-sqlite-profile --output target/profile.json
```

The [paired driver](../benchmarks/store_compare.py) uses four workers,
fresh processes and databases, and persistent sockets. It alternates which
application starts first. Each process warms with eight requests per
client before timing 4,096 or 12,288 operations. The driver verifies every
response, the final sequence, the empty table and database integrity.
Clients wait for replies before sending the next request. The separate
[paced driver](../benchmarks/backend-soak/README.md) also races a shared
revision and checks intentional errors. Both include client scheduling.

### Read a paired report

The Windows job on main compares StoreApi at `345729d` with the candidate
at both client counts. In the `store-paired-windows` artifact, inspect
`store-paired-8.json` and `store-paired-32.json` separately. Replaying
with `--write-summary` prints the same comparison as the Windows job
summary. Add `--max-write-p99-ms` or `--max-write-p999-ms` to the
`--verify` command to enforce a positive, finite millisecond budget
on **every candidate round**. A single over-budget round fails replay.
The baseline remains a reference. The shared CI hosts report timings
without imposing a deployment budget.

The Windows job also runs the paced workload on the baseline project.
Compare `store-paced-baseline.json` against `backend.json` from the
`native-windows-2025` artifact of the **same job** for the same GC mode.
To repeat from the checkout above,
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
  P95, P99 and P99.9, maximum latency and counts strictly over 50 and 100 ms.
  Inspect `pooled.writes` for POST, PUT and DELETE without reads. Both
  `paired_p99_ms.writes` and `paired_p999_ms.writes` use matched rounds.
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

With `--sqlite-tail` both applications capture bounded SQL intervals during
the timing rounds. Each `samples[].sqlite_tail.peak_and_slow_writes` lists
the peak and every write longer than 50 ms. For each entry inspect
`request_ns`, `commit_overlap_ns`, `checkpoint_overlap_ns` and
`other_sql_overlap_ns`. `retained_overlap_ns` counts their union. The raw
start offsets and SQL intervals allow replay. A checkpoint on another
worker may overlap a request without blocking it. A commit may belong to
a different group ahead of the request. Timings include tracing overhead.
Keep tracing identical across comparisons.

To isolate maintenance, compare `--baseline .` with
`--passive-checkpoint` and `--sqlite-tail`. Both variants then use the
same project. Only the candidate receives the maintenance switch. Verify
that the candidate's checkpoint group has calls before citing an effect.

With `--sqlite-samples 2`, two additional pairs run under the summary
profiler after all timing pairs. `sqlite_profiles` contains native bridge
durations and cache hits. Each process includes warmup, so 1,024 timed
records and 16 warmup records produce 1,040 reads and 3,120 mutations.
The driver checks transaction and savepoint counts. `sqlite_summary`
combines commits, writes per commit and commit durations across the
profiles. Profiled processes contribute no samples to the latency results.

Schema 3 reports support offline `--verify` with the matching source
trees. Use the original driver checkout for older reports. It checks driver, source and input hashes, pairing and counts, then
reconstructs statistics from integer timings and SQL profiles. Pass
`--compiler` to also check the original compiler file. Replay cannot
validate the original network responses or recover deleted binaries.
A same-run application comparison cannot measure the effect of compiler
or runtime changes shared by both variants. Keep correctness and
durability checks separate.

## Two-minute volume checks

[Two hosted Windows 2025 jobs](https://github.com/CSharpX/csharpx-lang/actions/runs/49945737822)
alternated the same native executable on each guest between its default
temporary location and the job volume. Only SQLite and its companion files
moved. One guest began with the default volume, the other with the job
volume. Both reversed order halfway through. Each location on each guest
received eight 120-second trials at 1,200/s and four at 400/s. All trials
kept 32 clients, four workers, 64 slots, one second of backlog, WAL,
the original 16-command policy and the native slow SQL counters. The client
and writer probes were off.

| Guest | Volume | 1,200/s complete | 1,200/s within budget | Unissued at 1,200/s | Worst complete P99.9 (ms) | Unissued at 400/s |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Forward | Default | 8/8 | 3/8 | 0 | 156.345 | 0 |
| Forward | Job | 8/8 | 8/8 | 0 | 33.145 | 0 |
| Reverse | Default | 6/8 | 0/8 | 19,326 | 700.549 | 1,255 |
| Reverse | Job | 8/8 | 8/8 | 0 | 31.554 | 0 |

Each row covers 1,152,000 scheduled writes at the high rate and 192,000
at the low rate. Rows with unissued requests fail regardless of latency
among successes. The forward default location had a pooled P99.9 of
93.279 ms. Five individual trials still missed at least one [latency,
queue or recovery budget](../benchmarks/store-arrivals/analysis.md#decisions).
The two jobs completed the collection protocol. That status does not
override any failed trial.

Use [the sustained directory check](../benchmarks/store-arrivals/series.md#check-a-prospective-data-directory)
on the intended host and storage. The guest disk identifiers cannot
establish physical topology or persistence across VM loss. Do not move
production data to temporary storage to reproduce these results.

In a [separate diagnostic run](https://github.com/CSharpX/csharpx-lang/actions/runs/49943628628),
the reverse guest's third joint trial completed 1,177 requests in its worst
three seconds. The 75 COMMIT intervals that overlapped that window
occupied 2,975.54 ms in total after clipping at both edges. The writer
spent no time on optional waits. Of the 74 groups that started COMMIT
inside the window, 73 were full. Only one group had more than 16 complete
commands ready at its initial snapshot. These timings include possible
descheduling. They support keeping the existing capacity until repeated
traces demonstrate ready commands beyond the cap. They cannot identify
the physical cause of a long commit.

## Thirty-minute Windows restart checks

[A separate hosted Windows 2025 job](https://github.com/CSharpX/csharpx-lang/actions/runs/49955420609)
ran normal and stress GC in the job directory first and then in the default
directory. Each mode ran a fresh process with eight clients and four workers.
The [paced mixed workload](../benchmarks/backend-soak/README.md) checked
18,000 waves of 66 responses, including 25 successful mutations per wave.
Each run verified 450,000 writes, 1,188,000 responses and the surviving row,
revision, sequence and integrity on clean restart.

| Location | GC | Load (s) | Late waves | Writes/s | Write P99 / P99.9 upper (ms) | Writes over 100 ms | Longest COMMIT (ms) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Job D | Normal | 1,805.88 | 0 | 249.19 | 3.931 / 5.019 | 0 | 30.1668 |
| Job D | Stress | 1,805.91 | 2 | 249.18 | 4.424 / 19.000 | 7 | 98.7735 |
| Default C | Normal | 1,820.03 | 211 | 247.25 | 18.000 / 103.000 | 480 | 398.2285 |
| Default C | Stress | 2,015.29 | 978 | 223.29 | 82.000 / 529.000 | 3,735 | 1,618.5924 |

Peak RSS stayed below 14 MiB. The largest rolling RSS growth was under
1.7 MiB, handle growth was zero and peak WAL stayed below 4 MiB. All four
runs passed their resource and recovery checks. A slow wave delays the next
wave. The default location under stress took over 33 minutes to finish a
nominal 30-minute run. A fixed arrival rate would continue offering work
during the stall. Use the [sustained test](#two-minute-volume-checks)
separately for that question. This single guest and fixed order cannot
isolate run order or host variation. Clean restart does not test power loss.

To check a prospective deployment, use an existing isolated directory on
the intended persistent volume. Choose fresh result paths for every run.
Run with the release compiler from the same checkout.

~~~powershell
$dir = "D:\isolated-test-data"
python -B benchmarks/test_store_recovery.py --compiler target/release/csxx.exe --database-dir $dir
if ($LASTEXITCODE -ne 0) { throw "Interrupted-request recovery failed" }
python -B benchmarks/backend_soak.py --compiler target/release/csxx.exe --database-dir $dir --gc both --seconds 1800 --deadline-seconds 2700 --max-wal-mib 32 --sqlite-tail --output target/mixed.json --progress target/mixed-progress.json
if ($LASTEXITCODE -ne 0) { throw "Mixed-load checks failed" }
~~~

## Investigating a slow window

For the [fixed-rate POST workload](../benchmarks/store-arrivals/README.md),
use [timestamp replay](../benchmarks/store-arrivals/analysis.md) to separate
late releases, dispatch delays and HTTP time before interpreting COMMIT
outliers. The [single-binary series](../benchmarks/store-arrivals/series.md)
isolates placement and client capacity. The [writer phase view](../benchmarks/store-arrivals/phases.md)
shows how much of a slow window overlaps COMMIT, optional waiting and
reply publication. These tools have separate inputs from the mixed,
paced backend workload below.

Open the `native-windows-2025` artifact. In PowerShell, inspect the
largest request delays in each GC mode.

```powershell
$report = Get-Content -Raw backend.json | ConvertFrom-Json
foreach ($run in ($report.runs | Where-Object workload -eq 'load')) {
    $run.mode
    $run.windows | Sort-Object max_us -Descending | Select-Object -First 5
}
```

Compare `max_start_skew_us` and `max_client_gap_us` against the slow
phases. The malformed POST and health probe bypass SQL, but the probe
runs after concurrent requests finish. A long gap outside a request
contributes to wave time without entering that request's latency. Inspect
`backend-profile.json` in the separate `backend-soak-windows-2025`
artifact for SQL duration histograms and statement reuse. The profile
covers another process, including warmup.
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

## Interpreting the mixed write tail

`store_commit_overlap.py` replays the two full paired reports through
the [CRUD gate](../benchmarks/store_crud_gate.py). For each client count
and arm it computes the pooled nearest-rank write P99.9, includes every
write tied at that boundary, then intersects the request window with
retained COMMIT intervals from that trial. The separate over-50-ms
cohort uses a strict threshold. Warmup is excluded. Adjacent intervals
are counted once. The output includes report hashes and the gate result.

Only the longest SQL calls are retained. The measured overlap is a lower
bound. It cannot associate a request with a specific transaction, separate
WAL sync from checkpoint work, or prove a device stall. Use the native
storage probe separately. The [checkpoint interval experiment](../benchmarks/store-arrivals/checkpoint-window/README.md)
changes only the writer's automatic interval in a staged copy.
