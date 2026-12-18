# Windows StoreApi measurements in 0.30 development

**Decision: keep the existing writer.** The short append window passed
both mixed workloads, but failed the fixed-rate queue budget in four of
eight high-rate trials and the P99.9 guard at 400 writes/s. A faster
pooled P99.9 at 1,200 writes/s cannot qualify the policy.

## Physical volume and comparison

The Windows 11 build 26300 x64 host used the [same fixed NTFS volume](windows-store-0291.md#host-and-comparison)
on the YMTC PC411 NVMe device. Both the HTTP client and server ran on
that machine over loopback. Other activity on the shared device was
uncontrolled. Python 3.12.10 ran the drivers. Both arms used the same
native x64 compiler from [CI 50331186590](https://github.com/CSharpX/csharpx-lang/actions/runs/50331186590)
and the routing and application sources from
[`f03ca22`](https://github.com/CSharpX/csharpx-lang/tree/f03ca22bd09c9cf5ae88e3f04482b9eadc43d140).
The compiler predates the new language features. This comparison measures
a change in application scheduling.

The [reproduction driver](../benchmarks/store-arrivals/append-window/README.md)
stages A (default) and B (a short wait for small insert bursts).
Each build uses `--release --no-cache`. Both require WAL and FULL or
EXTRA on each connection, preserve the 16-command limit and per-command
savepoints, and acknowledge writes after commit. The candidate can request
one 1 ms delay before starting a transaction. Neither arm uses passive
maintenance. No power loss was simulated.

## Scheduled inserts

Each [period](../benchmarks/store-arrivals/paired.md) ran eight 120-second
trials at 1,200/s followed by four at 400/s. Period two reversed the first
arm. Both used 32 clients, 64 slots, four workers and one second of
backlog. Each trial used a new database. All **2,688,000** offers completed
with no drops or faults. The driver matched responses to persisted rows
and verified SQLite integrity. Both periods passed offline verification
of the traces, schedule, source and compiler hashes.

Times in milliseconds start at the scheduled deadline. Percentiles are
nearest ranks over individual requests. COMMIT counts exclude warmups.
A COMMIT may include multiple sync calls.

| Writes/s | Arm | Completed | P99 | P99.9 | Worst trial P99.9 | Peak pending | COMMITs | Longest COMMIT (ms) |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,200 | A | 1,152,000 | 9.7253 | 90.0646 | 207.4891 | 252 | 329,742 | 216.9975 |
| 1,200 | B | 1,152,000 | 10.3423 | 84.0751 | 200.3695 | 284 | 243,550 | 257.7151 |
| 400 | A | 192,000 | 7.9546 | 14.7343 | 75.8503 | 43 | 167,262 | 185.5556 |
| 400 | B | 192,000 | 8.1693 | 23.8498 | 105.5693 | 55 | 167,379 | 213.2474 |

At 1,200/s every trial delivered at least 1,199.93 writes/s. Dispatch
P99 stayed below 1.1 ms. All queues returned to at most 12 pending for
a continuous second within the required time. The slowest confirmed
recovery started 557.4 ms after the peak. B reduced COMMITs by 26.1%.
Both arms still recorded six COMMIT calls over 100 ms at this rate.
Five baseline and four candidate trials exceeded 120 pending. Each arm
also exceeded 150 ms P99.9 once. The complete list of candidate misses
follows.

| Period and trial | Scheduled P99.9 (ms) | Peak pending | Missed limits |
| --- | ---: | ---: | --- |
| 1 / 02 | 200.370 | 284 | P99.9, peak |
| 1 / 08 | 93.535 | 190 | Peak |
| 2 / 01 | 92.188 | 185 | Peak |
| 2 / 07 | 126.832 | 228 | Peak |

At 400/s B increased P99 by 2.70% and P99.9 by **61.87%**. The latter
exceeds the 10% guard. Few long COMMITs can move the rank and further
runs are needed to attribute this difference.

## Mixed requests and restart

Each period ran 12 alternating pairs with POST, PUT, GET and DELETE,
plus two separate SQL profiles per arm. Eight clients used 32 slots and
32 clients used 64. Period two reversed the order of client counts. Each
eight-client comparison included 12,288 GETs and 36,864 writes per arm.
Each 32-client comparison included 36,864 GETs and 110,592 writes per arm.

| Period | Clients | Operation | A P99 (ms) | B P99 (ms) | A P99.9 (ms) | B P99.9 (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| 1 | 8 | GET | 0.9629 | 1.0216 | 1.3241 | 1.4157 |
| 1 | 8 | Writes | 6.2305 | 6.2898 | 9.5793 | 9.5223 |
| 1 | 32 | GET | 2.5514 | 2.4338 | 4.1908 | 3.7869 |
| 1 | 32 | Writes | 12.0164 | 8.4633 | 14.7820 | 11.3907 |
| 2 | 8 | GET | 0.9959 | 0.9185 | 1.3253 | 1.2490 |
| 2 | 8 | Writes | 6.3629 | 6.4089 | 11.0791 | 9.9791 |
| 2 | 32 | GET | 1.9605 | 2.0088 | 3.1659 | 3.2811 |
| 2 | 32 | Writes | 7.9337 | 7.9830 | 10.8430 | 10.8429 |

All 16 ranks met the 10% regression limit. The 32-client write P99.9
improvement was 22.94% in the first period and less than 0.01% in the
second. The second period does not establish a repeatable speedup.

A separate paced workload exercised B for 120 seconds per GC mode.
Normal and stress GC each verified 79,200 measured requests, the
surviving row and sequence after restart, integrity and resource limits.
The peak sampled WAL size was 4,124,152 bytes in both runs, below 32 MiB.
These are short recovery checks. The [OrdersApi endurance workload](backend-stability.md#ordersapi-endurance)
uses a different database and service.

## Instrumented control

A separate [WAL replay](../benchmarks/store-arrivals/wal-queue.md) of A
observed 41,683 measured commits and 41,855 WAL sync calls across 144,000
inserts. One WAL sync occupied 324.5036 ms. During its guaranteed interval
389 requests reached the driver. With 32 clients at least 357 had to
remain pending immediately before the interval ended. The observed peak
was 364. That interval alone places a **204.0384 ms lower bound** on
scheduled P99.9 with this single writer and recorded arrivals. Observed
P99.9 was 240.1738 ms. Timing cannot distinguish a storage delay from
an OS, driver or host pause. This traced run is excluded from both
fixed-rate periods.

## Hosted controls

The hosted runner instead compares the default service with the
[pinned 0.28 application](https://github.com/CSharpX/csharpx-lang/tree/345729d56dae1ed51b44c3b73cae6020f18134bb/examples/StoreApi).
The two runs below used identical StoreApi sources across runs.
Each hosted comparison builds both arms with that job's compiler.
The historical application uses the host synchronization setting.
Each row shows pooled write P99.9 in milliseconds. Raw samples were
replayed against both source trees.

| CI run | Clients | Historical | Default | Change |
| --- | ---: | ---: | ---: | ---: |
| [50352558399](https://github.com/CSharpX/csharpx-lang/actions/runs/50352558399) | 8 | 24.0907 | 29.4323 | +22.17% |
| 50352558399 | 32 | 25.2551 | 27.3760 | +8.40% |
| [50355473955](https://github.com/CSharpX/csharpx-lang/actions/runs/50355473955) | 8 | 36.0294 | 33.7516 | −6.32% |
| 50355473955 | 32 | 46.0671 | 40.3173 | −12.48% |

Both eight-client write ranks missed the guard in the first run.
All eight ranks met it in the second. CI warns about hosted performance
misses and fails on invalid evidence. Inspect the actual comparisons
before drawing conclusions about performance.

## Rate-sensitive writer follow-up

C is the [rate-sensitive policy](../benchmarks/store-arrivals/append-window/README.md).
It can request 6 ms before opening an insert transaction after a sustained
rate of at least 900 completed appends/s. It stops requesting waits after
a conditional change. The experiment used the same physical volume,
driver, compiler, synchronization and group size as A/B. The first
[fixed period](../benchmarks/store-arrivals/paired.md) used the same
file labels A and B, with B now identifying C. Keep these samples separate
from the earlier two periods.

All 1,344,000 writes completed without drops or faults. All traces,
persisted rows and integrity checks passed. **C failed three of four
high-rate trials in the first period.** The second period was omitted
because a single miss already disqualifies a candidate. This is a
partial comparison. Repeating the same protocol with different starting
conditions could change the magnitudes.

| Writes/s | Arm | P99 (ms) | P99.9 (ms) | Peak pending | COMMITs | Longest COMMIT (ms) |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 1,200 | A | 8.9836 | 96.0661 | 237 | 166,393 | 213.4489 |
| 1,200 | C | 15.8304 | 152.8867 | 310 | 53,049 | 266.8361 |
| 400 | A | 9.1980 | 100.4959 | 83 | 79,570 | 284.1712 |
| 400 | C | 9.6708 | 200.6377 | 90 | 80,483 | 300.0179 |

C exceeded the queue limit in trials 03, 05 and 08. Scheduled P99.9
was 213.65 ms in trial 05 and 235.83 ms in trial 08. The longest COMMIT
in trial 05 took 92.80 ms, while maximum dispatch lag was 257.98 ms.
These extrema need not describe the same request. The evidence does
not support attributing every slow response to one long COMMIT.
C also missed the 400/s P99.9 guard by increasing the pooled value
99.65% relative to this period's A.

### Direct synchronization counts

Four separate [VFS captures](../benchmarks/store-arrivals/sync-counts.md)
ran for 120 seconds at 1,200/s in ACCA order. The driver verified 144,000
inserts in each run. Warmups are excluded. The longest WAL time is the
largest sum of WAL sync intervals within one COMMIT.

| Trial | COMMITs | WAL sync calls | Database sync calls | Longest WAL time (ms) | Scheduled P99.9 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| A1 | 40,712 | 40,882 | 85 | 6.8730 | 32.5144 |
| C1 | 13,123 | 13,183 | 30 | 11.1643 | 39.3683 |
| C2 | 13,166 | 13,226 | 30 | 6.4247 | 41.5961 |
| A2 | 42,123 | 42,297 | 87 | 308.4639 | 223.5900 |

C reduced the number of observed WAL sync calls from 83,179 to 26,409
for 288,000 measured writes per arm (68.25%). The two A trials show why
sync count alone is insufficient to predict a rare stall. Timings with
the probe are excluded from the fixed-rate verdict.

### Mixed controls

Every comparison used the same 12-pair protocol at each client count.
The historical control took the immediate writer and Program from
`345729d` with the current routing library. To hold durability fixed,
it copied A's `RequireSync` and `OpenWorker`, called `RequireSync(anchor)`
after selecting WAL and used `OpenWorker` on every worker open. This
differs from the original hosted control. A/A separately compared two
builds of identical sources.

| Comparison | 8 clients, write P99.9 (ms) | 32 clients, write P99.9 (ms) | Misses across eight GET and write ranks |
| --- | --- | --- | --- |
| Historical → A, first | 10.1902 → 10.5858 | 11.1224 → 11.8331 | None |
| Historical → A, second | 9.7253 → 9.8012 | 11.7526 → 11.4305 | None |
| A → A | 10.4414 → 9.3222 | 11.1206 → 12.4702 | 8-client GET P99 and P99.9, 32-client write P99.9 |
| A → C, first | 9.3944 → 10.1393 | 11.8129 → 11.8073 | 8-client GET P99.9 (+13.93%) |
| A → C, second | 10.8851 → 10.8672 | 13.1921 → 12.9232 | None |

The default met both comparisons against the historical control on this
volume. The identical-source comparison exceeded the 10% budget on three
ranks. Leave the limits intact. C passed both 120-second paced recovery
checks with 79,200 measured requests per GC mode, a sampled WAL peak of
4,124,152 bytes and no sampled handle growth. Retain both policies only
as experiments.

The [hosted diagnostic](https://github.com/CSharpX/csharpx-lang/actions/runs/50363845838)
recorded eight-client write P99.9 of 17.5467 and 8.6254 ms in a same-source
comparison. The first A/C pair set reduced that rank by 24.99% while the
second increased it by 94.06%. The [corresponding regular CI run](https://github.com/CSharpX/csharpx-lang/actions/runs/50363807539)
passed its correctness checks but flagged eight-client GET P99 (+30.06%)
and P99.9 (+22.79%) against the unmodified historical application.
No reproducible resolution of the Windows tail regression is established.

## Capture identifiers

SHA-256 hashes identify the private reports. The files contain raw request
timings and remain outside the SDK.

| Input | SHA-256 |
| --- | --- |
| Windows compiler | `da5be7383eb1bd06e79e76b8e284f1abcd30cb6fb6a282a523d1f5365132007c` |
| A Notes.csxx | `24d20b7ad1d920cf248ad2e3b7ddfd6f566c12a6c5d3bcc600b57c4c4c8fb157` |
| B Notes.csxx | `dcd18b794733a0bed3d1368a73cc92927fa1a4e0d3881354b7685f76a683b50b` |
| Instrumented control archive with warmup trials | `9314483101815b6e829a0121965437e39396d2943ce18d435666160187ae3eaf` |
| Fixed period 1 | `e671c27141266f1b52e7db5e508cfc029bd831316b84b8444bc978acf5d053eb` |
| Fixed period 2 | `c8970ac6732b24c6d5a4340fec5aee053d6bb2aa11664061f410bd84877e8fba` |
| CRUD period 1 | `7df7e6c3b9968f750cbfe89e51c277dd61c089127f36a7c9b50d36a897c78c61` |
| CRUD period 2 | `9f12a8aab11d91468421d74f9bb3d58152080366c89357bc8a489e9f80f5b87e` |
| Recovery | `5681cdda8f47a7135c139f3967b687fe9c6c97ea8ea6282600e32a97a342739a` |
| Rate-sensitive Notes.csxx | `6ac4ba68f2bd349bb7244002bfba9a0329807603d9ca909504d9ab442fb7ffee` |
| Historical control with explicit sync | `709e5dc42b51abc8f1ccd78e4b04bb2568d30f2f01efd5fefdd0b169bdf7d0d0` |
| C fixed period 1 | `f6c92e670b735161872a5d951d3db5debc0c170cafddb9c2e90d48f41e529178` |
| C mixed 1 | `f5dd4b4ab39a4e746e3e0202e0434534e30dae85a3e67f247d1bda0a3213342f` |
| C mixed 2 | `3ec1da4fbb948a5a17c51c5369130e8c0e947a8f09858f48676ab2b285bfb0ba` |
| Physical VFS captures | `338a9833cc76f051d75a518f61de629d4a45f206ea9d55bc09047a50926b9331` |
| Same-source comparison | `0e5712584353f5eb776559f365600c87577f798a6c1cdab127763380a3a1ecfc` |
| Historical comparison 1 | `73ced58f786d5394c0174e8ad973c738db56bc167e3877fe5e7bd9df53655c04` |
| Historical comparison 2 | `8a41b3eac9dd674a6595bc663557467fbf029bc95b57d414fa63ba17f418ac6b` |
| C recovery | `d7e915b64e79e1df16cbf6bd4bd07923a342c6465b7f14d35fa54db917ee28d7` |
