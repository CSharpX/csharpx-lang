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
