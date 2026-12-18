# StoreApi on a Windows 11 persistent volume

This development experiment isolates the optional wait policy. The
default still starts considering a delay at 12 slow commits out of 16.
The experiment requires 16 consecutive slow commits to enter that state.
Both stop below 12. See [the writer rules](../examples/StoreApi/README.md#experimental-wait-policy)
and the [reproduction instructions](../benchmarks/store-arrivals/wait-policy/README.md).

## Host and comparison

The December 18, 2026 run used Windows 11 Pro for Workstations, build
26300 x64, an Intel Core Ultra X7 358H with 16 logical processors and
31.5 GiB of visible memory. SQLite files and their journals lived on a
fixed NTFS volume on a YMTC PC411-1TB-D NVMe SSD, with 512-byte logical
and 4,096-byte physical sectors. The boot volume shares the device.
The load generator, server and reports ran on that same computer.
The HTTP listener used loopback. Other host activity was uncontrolled.

The service loaded Windows SQLite 3.53.4. The Python 3.12.10 verifier
used SQLite 3.49.1. Both arms used the x64 native compiler from
[CI 49973251607](https://github.com/CSharpX/csharpx-lang/actions/runs/49973251607),
version `0.29.0-alpha.1`, LLVM-MinGW Clang 23.1.7 and release optimization.
These timings measure an application change with a fixed compiler. They
predate the channel GC accounting change in this development cycle.

* A runs the checkout's StoreApi with the default wait rule. B compiles
  a separate copy with only the final wait argument set to `true`.
  No timed invocation uses the passive checkpoint or writer probe.
* Both arms require WAL and at least FULL synchronization on each open,
  including after recovery. Both limit groups to 16, use savepoints and
  reply after commit. No extra retries, clients or backlog were added.
* The historical [0.29 application](https://github.com/CSharpX/csharpx-lang/tree/1f771df/examples/StoreApi)
  relied on the system synchronization setting. A includes the new
  explicit check. This experiment cannot quantify its cost or the
  performance difference from the historical binary.

## Mixed reads and writes

Each client count ran 12 alternating pairs and two separate SQL profiles
per arm. Four workers served 32 slots for eight clients and 64 slots for
32 clients. Every timed request sequence used POST, PUT, GET and
DELETE. Times below are pooled nearest ranks in milliseconds, computed
from individual requests. The [guard](../benchmarks/store_crud_gate.py)
compares each of the eight ranks against a maximum 10% increase.

| Clients | Method | Requests per arm | A P99 | B P99 | A P99.9 | B P99.9 |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 8 | GET | 12,288 | 1.0401 | 0.9980 | 1.4303 | 1.3275 |
| 8 | Writes | 36,864 | 6.3699 | 6.3266 | 10.0591 | 10.3370 |
| 32 | GET | 36,864 | 2.1513 | 2.1116 | 3.3818 | 3.4571 |
| 32 | Writes | 110,592 | 7.9710 | 8.0980 | 11.3397 | 11.6946 |

All eight comparisons met the budget. The largest increase was 3.13%
for write P99.9 at 32 clients. There is no consistent improvement across
these ranks. Repeating the experiment on another host or time period
may change the direction.

## Recovery and resources

Both policies passed interrupted-client, injected write failure, reply
ownership, ID, revision, sequence and integrity checks with one and four
workers under normal and stress GC. A separate paced run used policy A,
eight clients, four workers and 32 slots for 120 seconds per GC mode.
It checked 79,200 responses per mode including 30,000 successful writes.
The latency columns here are histogram upper bounds in milliseconds.

| GC | All P99 | All P99.9 | Write P99 | Write P99.9 | Sampled peak RSS | Maximum handle growth | Late waves |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Normal | 9.387 | 17 | 11 | 22 | 13.59 MiB | 3 | 1 |
| Stress | 13 | 20 | 14 | 25 | 8.22 MiB | 3 | 5 |

Both processes restarted with the expected surviving row and sequence.
The sampled WAL peak was 4,124,152 bytes in both modes, below the 32 MiB
budget. No measured request exceeded 100 ms. Pacing can stretch when a
wave runs late. This test cannot establish fixed-rate capacity, long-term
memory stability or physical power-loss recovery.

## Fixed-rate writes

**Neither wait policy passed the predeclared acceptance criteria.** Keep
the default. The experimental policy failed three high-rate trials and the
low-rate P99.9 guard. Its lower pooled high-rate P99.9 hides a worse
single trial and does not justify switching.

Each trial used a new database, 32 clients, 64 slots, four workers, a
one-second backlog and 120 seconds of scheduled arrivals. The order was
fixed before collection. Both arms together completed and verified
2,688,000 measured writes with no drops or request faults. Timings are
milliseconds from the planned arrival, including any dispatch delay.
The pooled columns use individual latencies, with one rank per arm and
rate. Worst columns are separate per-metric maxima across trials.

| Arm | Offered/s | Completed | Pooled P99 | Pooled P99.9 | Worst P99 | Worst P99.9 | Worst dispatch P99 | Max Q | Passed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A | 1,200 | 1,152,000 | 8.921 | 81.151 | 10.504 | 236.929 | 1.112 | 361 | 4/8 |
| B | 1,200 | 1,152,000 | 8.629 | 60.245 | 10.226 | 257.761 | 1.110 | 390 | 5/8 |
| A | 400 | 192,000 | 7.844 | 28.237 | 8.791 | 110.668 | 1.001 | 56 | 4/4 |
| B | 400 | 192,000 | 8.547 | 123.194 | 10.312 | 244.469 | 1.320 | 108 | 4/4 |

At 1,200/s every trial sustained at least 1,199.92 completed writes/s.
All met the P99 (100 ms), dispatch P99 (75 ms) and recovery budgets.
Seven exceeded the 120-request pending queue limit. Three of those also
exceeded 150 ms at P99.9. In each of the three, the queue exceeded 60
at the end of three consecutive 100 ms windows. The first trigger times
were 86.1 s in trial 04, 12.4 s in 06 and 45.8 s in 08. Recovery from
each qualifying peak to the start of a full second at or below 12 took
at most 101 ms. These were short, severe stalls.

At 400/s the per-trial check requires completion and correctness. The
separate pooled comparison limits both increases to 10%. B increased
P99 by 8.96% and P99.9 by **336.29%**. Four pairs are too few to
attribute these extremes to the wait rule. No timing limit was relaxed.

### Per-trial results

The last number of each trial name is its rate. Q counts released
requests waiting to be issued. The peak time is relative to the
scheduled start of that trial. The worst three-second window counts
completed writes by actual completion time.

| Trial | Goodput/s | P99 | P99.9 | Dispatch P99 | Peak Q | Peak at (s) | Worst 3 s (writes/s) | Result |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 01-A-1200 | 1199.94 | 8.116 | 31.286 | 1.065 | 89 | 102.841 | 1169.00 | ok |
| 02-B-1200 | 1199.94 | 8.985 | 63.887 | 1.063 | 137 | 79.978 | 1145.33 | over_budget |
| 03-B-1200 | 1199.95 | 7.893 | 25.797 | 1.042 | 67 | 64.854 | 1177.00 | ok |
| 04-A-1200 | 1199.95 | 10.504 | 236.929 | 1.112 | 361 | 86.100 | 1071.00 | over_budget |
| 05-B-1200 | 1199.95 | 8.278 | 27.905 | 1.053 | 86 | 102.779 | 1170.33 | ok |
| 06-A-1200 | 1199.96 | 9.540 | 182.067 | 1.086 | 296 | 12.364 | 1093.00 | over_budget |
| 07-A-1200 | 1199.93 | 8.430 | 30.564 | 1.053 | 77 | 102.757 | 1173.67 | ok |
| 08-B-1200 | 1199.96 | 10.226 | 257.761 | 1.110 | 390 | 45.798 | 1061.33 | over_budget |
| 09-A-400 | 399.99 | 8.791 | 110.668 | 1.001 | 56 | 29.058 | 371.67 | ok |
| 10-B-400 | 399.99 | 8.471 | 244.469 | 0.978 | 108 | 83.018 | 354.00 | ok |
| 11-B-400 | 400.00 | 8.224 | 110.514 | 0.978 | 55 | 23.058 | 371.33 | ok |
| 12-A-400 | 399.99 | 7.729 | 21.176 | 0.950 | 10 | 19.970 | 387.00 | ok |
| 13-B-1200 | 1199.94 | 9.182 | 127.203 | 1.069 | 229 | 76.841 | 1115.33 | over_budget |
| 14-A-1200 | 1199.95 | 8.792 | 121.747 | 1.064 | 225 | 69.449 | 1116.00 | over_budget |
| 15-A-1200 | 1199.94 | 8.256 | 26.761 | 1.045 | 75 | 102.734 | 1174.00 | ok |
| 16-B-1200 | 1199.94 | 8.352 | 31.291 | 1.049 | 71 | 102.825 | 1175.67 | ok |
| 17-A-1200 | 1199.96 | 9.915 | 87.905 | 1.091 | 127 | 46.247 | 1148.00 | over_budget |
| 18-B-1200 | 1199.94 | 8.305 | 31.050 | 1.049 | 87 | 102.788 | 1169.67 | ok |
| 19-B-1200 | 1199.97 | 8.331 | 29.296 | 1.048 | 82 | 102.814 | 1172.33 | ok |
| 20-A-1200 | 1199.93 | 8.173 | 25.239 | 1.040 | 62 | 64.821 | 1179.00 | ok |
| 21-B-400 | 399.99 | 7.796 | 15.433 | 0.994 | 4 | 89.649 | 389.33 | ok |
| 22-A-400 | 399.99 | 7.670 | 13.338 | 0.975 | 10 | 80.538 | 395.67 | ok |
| 23-A-400 | 399.99 | 7.541 | 13.245 | 0.971 | 10 | 80.507 | 396.00 | ok |
| 24-B-400 | 399.99 | 10.312 | 123.112 | 1.320 | 54 | 12.531 | 372.00 | ok |

### What happened near the peaks

Replaying the raw reports with [ArrivalAudit](../examples/ArrivalAudit/README.md)
reproduced the scheduled percentiles and queue peaks. All seven high-rate
misses had 32 requests in flight at the first queue maximum. The nine
passing trials had at most eight. This separates two observed queue states
on this machine. The counts alone cannot identify which operation stalled.

For the seven high-rate misses and the largest low-rate queue, compare
the longest recorded SQLite COMMIT with the peak. The gap is the time
of the peak minus the end of that call. The completion column counts
all HTTP completions during the call, including replies from earlier
transactions. The last column measures the start of sustained recovery
from the queue peak. The clocks share the Windows performance counter.

| Trial | COMMIT start (s) | Duration (ms) | Batch | Completions | Gap (ms) | Recovery (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 02-B-1200 | 79.841 | 137.120 | 3 | 4 | +0.137 | 26.033 |
| 04-A-1200 | 85.774 | 322.268 | 4 | 2 | +4.317 | 85.747 |
| 06-A-1200 | 12.094 | 268.541 | 4 | 4 | +0.622 | 71.962 |
| 08-B-1200 | 45.451 | 347.191 | 3 | 3 | +0.486 | 99.342 |
| 10-B-400 | 82.670 | 343.761 | 1 | 1 | +4.230 | 23.333 |
| 13-B-1200 | 76.624 | 213.218 | 3 | 4 | +3.719 | 52.374 |
| 14-A-1200 | 69.237 | 211.101 | 3 | 3 | +0.326 | 53.925 |
| 17-A-1200 | 47.283 | 10.798 | 5 | 3 | -1046.042 | 100.885 |

Six of the seven high-rate queue peaks fell within 4.4 ms after the
longest recorded COMMIT. Those calls took 137–347 ms and covered just
three or four inserts each. Enlarging the batch cap would not let the
writer accept more work inside one of those calls. The trace records
elapsed time in SQLite and cannot isolate device, checkpoint, process
scheduling or other host activity.

Trial 17 needs a different explanation. At 46.0–46.1 seconds the
generator released 119 requests and clients issued and completed 38.
Near the peak at 46.247 s, both issue and completion streams had a gap
of about 51 ms. The longest COMMIT in the entire trial was 10.8 ms.
The existing trace cannot assign that gap to one component.

The [allocation experiment](../benchmarks/store-arrivals/insert-buffer)
measures a separate change. Its memory counts have no bearing on these
latency results.

### Hosted runner comparison

[CI 50168087725](https://github.com/CSharpX/csharpx-lang/actions/runs/50168087725)
passed its correctness and replay checks. Its Windows runner compared
the 0.28 application with the default development application in 15 s
probes at 1,200/s. Candidate P99/P99.9 was 442.57/531.37 ms and
586.36/666.21 ms. Both applications had long queues. The hosted CRUD
comparison met the 10% guard. These jobs use a different host, baseline,
compiler and duration. Exclude them from the physical-volume series.

## Evidence identifiers

SHA-256 digests identify the original private files for later replay.
They do not authenticate the hardware or substitute for a fresh run.

| File | SHA-256 |
| --- | --- |
| Compiler | `d3268e6a4d0df73a13466becda2991025d038d2d3f2b92177679cbcd423e70d2` |
| Trial harness | `d758adacdf724e5f5a21ec8db23a967ddee4ef97292eb5a661a08c845e4c6228` |
| Paired CRUD, 8 clients | `8630cc959ad8de8599f4070d28ca00d57e2c88d73eba093f4cb6020e3f186165` |
| Paired CRUD, 32 clients | `556dd3181b620715d60f5957081bb76705d80387eb2a05e91d4cd81780fc7113` |
| Paced run, A | `9219a95fb1bea956ab9384140d874fa43a65befb3aef9df8c67e04f5866898b0` |
| Fixed-rate results manifest | `8cf3b7e874d06d003ca7d1dcedeb6a0fc051e4e60c6ea680729af9486b6cdfcc` |
| Fixed-rate verdict | `0de6ec7e5ca5daae953ed3067cc74c9783c30825185b56fec81a5d8e3c0dac1d` |

## Independent durable file alongside WAL sync

A separate experiment on the same physical Windows volume used the x64
compiler from [25cd568](https://github.com/CSharpX/csharpx-lang/commit/25cd568).
A second native process wrote distinct 4 KiB pages to a fresh file at
20 Hz for 145 seconds, calling `FileStream.Flush(true)` after every page
and reading back all bytes at the end. Each traced StoreApi run offered
1,200 writes/s for 120 seconds on loopback with 32 clients, 64 slots,
four workers and a 1,200-request backlog. Each run completed 144,000
measured writes and passed database validation. The extra writer changes
the workload. These captures cannot qualify a release.

| Trial | Scheduled P99 ms | P99.9 ms | Over 100 ms | Peak pending | WAL sync batches over 100 ms | Separate flushes over 100 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| T1 | 11.079 | 125.785 | 275 | 159 | 3 | 3 |
| T2 | 9.300 | 99.484 | 141 | 144 | 2 | 2 |

All five slow WAL batches contained one WAL sync each. Every one overlapped
a different slow flush in the independent process. Conservative lower
bounds for the overlapping time were 108.0181, 103.4677 and 110.5152 ms
in T1 and 112.7595 and 102.3913 ms in T2. The [clock replay](../benchmarks/store-arrivals/writer.md#compare-wal-synchronization-with-another-file)
subtracts every nanosecond outside WAL sync in the recorded file-call
interval. Both queues exceeded 120. Shared elapsed time warrants looking
beyond the SQL statements. It cannot distinguish host pauses from the
operating system, filter drivers or storage device. The intervals between
stalls varied across these captures.

## Grouping on a busy volume

The next series stopped the second writer and removed VFS instrumentation.
Both arms used the same compiler, host and connection settings as T1 and T2.
A used the shipping writer. B used a [private grouping experiment](../benchmarks/store-arrivals/wal-window)
with the default 2 ms timer. The added rule targets three to five ready
commands after a sustained window of commits taking at least 2 ms. No
transaction is held while waiting. Each high-rate trial lasted 120 seconds.
Each low-rate trial lasted 30 seconds with a backlog of 400. Both arms
kept automatic checkpoints, FULL or stronger synchronization, a limit
of 16 commands per transaction and replies after commit.

| Trial | Offered/s | Measured commits | Scheduled P99 ms | P99.9 ms | Over 100 ms | Peak pending |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A1 | 1,200 | 43,153 | 9.237 | 125.736 | 183 | 228 |
| B1 | 1,200 | 24,487 | 9.800 | 53.959 | 39 | 134 |
| B2 | 1,200 | 24,405 | 9.873 | 47.039 | 3 | 108 |
| A2 | 1,200 | 40,753 | 8.840 | 61.489 | 25 | 104 |
| B3 | 400 | 9,943 | 9.104 | 13.363 | 0 | 2 |
| A3 | 400 | 9,917 | 9.204 | 14.044 | 0 | 3 |
| A4 | 400 | 9,941 | 9.005 | 13.623 | 0 | 3 |
| B4 | 400 | 9,930 | 8.937 | 13.545 | 0 | 2 |

All 624,000 requests completed without drops or errors. Each database
passed content, sequence and integrity checks. Commit counts exclude the
32 serial warmups. At 1,200/s, B used 41.7% fewer commits in total, with
higher P99 and lower P99.9 in both pairs. One trial in **each** arm
exceeded the queue budget of 120. Commit counts alone cannot measure
WAL sync duration. Two pairs are insufficient to change the default.

The same two arms ran 12 alternating mixed CRUD pairs at each client
count, followed by two separate SQL profile pairs. The [pooled guard](latency.md#interpreting-the-0291-development-changes)
uses an independent 10% regression limit for each row and percentile.

| Clients | Operation | A → B P99 ms | Change | A → B P99.9 ms | Change |
| ---: | --- | ---: | ---: | ---: | ---: |
| 8 | GET | 0.9492 → 1.0436 | +9.95% | 1.3445 → 1.3691 | +1.83% |
| 8 | Write | 6.1534 → 6.2531 | +1.62% | 9.3256 → 9.1947 | −1.40% |
| 32 | GET | 1.9677 → 1.9651 | −0.13% | 3.5485 → 3.3065 | −6.82% |
| 32 | Write | 8.0028 → 8.0494 | +0.58% | 11.5849 → 11.5294 | −0.48% |

All eight comparisons passed. The eight-client GET P99 was close to
the limit. This result does not offset the fixed-rate queue miss.

## Follow-up with the 0.29.1 development sources

These measurements used the Windows x64 SDK built by
[CI 50211736244](https://github.com/CSharpX/csharpx-lang/actions/runs/50211736244)
at `5effd60`, before changing the package version for the preview. The
compiler still reported `0.29.0-alpha.1`. StoreApi explicitly sets FULL
even on a connection that already reports FULL, preserves EXTRA and
verifies the result. The platform checkpoint interval remains unchanged.

Two 120-second runs on the same physical host completed all 144,000
requests each at 1,200/s. With 32 clients, 64 slots, four workers and
a backlog of 1,200, scheduled P99 was 8.927 and 8.321 ms, P99.9 was
61.714 and 35.330 ms and the pending peaks were 99 and 93. Two further
30-second runs at 400/s had P99.9 of 13.443 and 13.190 ms. Each run
passed content, sequence and integrity checks.

With that compiler held fixed, 12 alternating mixed pairs at each
client count compared the applications at `e95596b` and `5effd60`.
Pooled write P99.9 went from 9.819 to 9.605 ms at eight clients and
11.161 to 10.955 ms at 32. All eight read and write ranks stayed
within the 10% regression budget. A separate hosted comparison against
0.28 exceeded that budget for eight-client GET P99 and P99.9.

The results do not establish a latency guarantee. With the earlier
compiler, both 1,200/s runs of the updated service exceeded 150 ms
at P99.9 and reached pending peaks of 231 and 226. A separate VFS
trace of the earlier service captured a 213.393 ms COMMIT including
one 213.284 ms WAL sync and zero main database syncs. A larger automatic
checkpoint interval reduced the frequency of main database syncs but
missed the low-rate write and mixed read guards. It remains an
[isolated experiment](../benchmarks/store-arrivals/checkpoint-window/README.md).
