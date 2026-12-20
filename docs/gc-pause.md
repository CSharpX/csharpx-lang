# Compare GC pause targets and task array reuse

`CSXX_GC_TARGET_US` controls per-heap collection feedback in native
programs. The default value `0` keeps a fixed 1 MiB allocation budget.
Values from 1 through 1,000,000 select a target in microseconds. A target
is a scheduling hint. An individual pause can exceed it.

Each logical heap starts with a 1 MiB budget unless both feedback and
task array reuse are enabled as described below. An observed pause above
the target halves that heap's budget, down to 64 KiB. A positive pause
below half the target doubles it, up to the initial budget. Intermediate samples,
exact boundary values and zero durations leave the budget unchanged.
Stress GC disables feedback. A task keeps its own budget when it resumes
on another worker.

The next threshold is the number of surviving bytes plus the larger of
that count and the new budget, saturating at the largest representable
size. A large live graph can therefore outweigh the budget. Allocation
requests a collection at a compiler safepoint. This policy places no hard
limit on live memory, RSS or the time before a safepoint.

## Task array reuse in 0.34

`CSXX_GC_TASK_ARRAY_REUSE_BYTES` sets one byte limit across all eligible
array sizes on a running worker. The default is zero. The runtime accepts
0 through 1,048,576. For a workload that repeatedly creates temporary
arrays, try 131,072 bytes and `CSXX_GC_TARGET_US=50` together.

* Only unreachable rank-one arrays with untraced elements of width 1, 4
  or 8 bytes can enter the new cache. The allocation including its header
  must be 136 through 1,024 bytes in steps of eight. The worker must hold
  the sole physical owner. Proxies, shared buffers, rentals and matrices
  follow their existing release paths.
* A hit requires an exact allocation size. The runtime zeros the entire
  block before initializing the new identity, length and element metadata.
  Widths can differ between uses of one block. Logical allocation counts
  and the safepoint policy still apply to every hit.
* This limit is separate from `CSXX_GC_TASK_REUSE_BYTES` for small objects.
  Both draw from `CSXX_GC_PROCESS_REUSE_BYTES` when configured. A failed
  reservation releases the object immediately. A hit or trim returns the
  reserved bytes. `CSXX_GC_STRESS=1` disables both caches and feedback.
* Only the current execution of a job can use its worker's free lists.
  The runtime trims them on suspension, before lending the worker to
  another job and at completion. A resumed task keeps its allocation
  budget but starts with empty lists. The main heap has no array cache.

With both controls enabled, the initial and maximum task allocation budget
is the larger of 64 KiB and the array cache limit. Shorter sweeps let a
larger fraction of newly dead arrays fit in the cache before the next
allocation burst. This affects every allocation in the task, including
workloads with few eligible arrays or a tighter process cap. More frequent
collections can cost throughput. Disabling feedback retains the fixed
1 MiB budget even with the cache enabled. The live-heap floor still applies.

The [Lean model](../formal/ArrayCache.lean) checks exact size classes,
credit arithmetic and the feedback ceiling for 64-bit sizes. It assumes
the runtime's liveness and ownership decisions. See the
[native tests](../tests/native/tasks.c) and
[profile integrations](../tests/gc_profile.rs) for the runtime checks.

## Run the comparison

From a checkout with Python 3.11 or later, Clang and a built compiler,
choose a new report path for each run.

```sh
python3 -B benchmarks/gc_pause.py --compiler target/release/csxx --target-us 50 --array-cache-bytes 131072 --rounds 6 --iterations 131072 --output target/gc-pause.json
```

For a short Windows check, use PowerShell.

```powershell
python -B benchmarks/gc_pause.py --compiler target/release/csxx.exe --smoke --output target/gc-pause-smoke.json
```

The [driver](../benchmarks/gc_pause.py) builds one native executable
with `--release --no-cache`. Eight independent tasks each allocate
short-lived 256-byte arrays. Every iteration writes two fields, checks
an untouched byte and accumulates a checksum. The driver verifies all
eight output lines in submission order in every process. The worker
limit is eight. Actual parallelism depends on scheduling and available CPUs.

All arms run the same executable. The driver clears inherited `CSXX_GC_*`
settings, disables stress mode and enables parallel worker startup.
Only the two controls below vary between arms.

| Arm | Target (µs) | Array cache (bytes) | Maximum task budget |
| --- | ---: | ---: | ---: |
| `control` | 0 | 0 | 1 MiB |
| `adaptive` | 50 | 0 | 1 MiB |
| `cached` | 0 | 131,072 | 1 MiB |
| `combined` | 50 | 131,072 | 128 KiB |

The table shows the driver's defaults. Override them with `--target-us`
and `--array-cache-bytes` (65,536 through 1,048,576 for this workload).
Use `--array-cache-bytes 0` for just the original two arms, including
when running a 0.33 compiler. The combined arm measures both feedback
and the cache-dependent ceiling. These data alone cannot separate the
effect of the ceiling from the cost of more frequent sweeps.

* **Throughput** uses one unmeasured warmup per arm followed by an even
  number of rounds. Each pair reverses the order and the next pair
  rotates its starting arm. Each sample includes process launch,
  worker startup, all jobs, printing and shutdown. Divide total arrays
  by median elapsed time to obtain arrays per second. Each entry in
  `compared_to_control` reports throughput change as a percentage and
  P99 and summed pause deltas in nanoseconds. The top-level
  `throughput_change_percent` still compares adaptive against control.
* **Pauses** come from one separate [event profile](gc-profile.md#schema-1)
  per arm. The driver pools individual collections across heaps, reports
  the nearest-rank P99, maximum and sum, and checks managed byte accounting.
  The final task pause includes any remaining array cache disposal.
  Trims on suspension or worker lending fall outside those pause samples.
  The driver verifies equal logical allocations between arms, worker
  reuse when expected, the array limit and empty caches at task exit.
  It replays each heap's budget independently and verifies the adaptive
  events' `next_budget_bytes` and `next_threshold_bytes`. Budget changes
  count actual decreases and increases. Repeated hits at a limit do
  not count as changes.
* **Smoke mode** fixes two rounds and 8,192 arrays per job. It checks
  correctness and profile structure. With fewer than 100 collections
  P99 equals the maximum. Use longer runs and multiple repetitions for
  performance conclusions.

Keep the JSON report for the source, compiler and binary hashes, raw
elapsed times, run order and all complete profiles. Event tracing adds clock reads,
locking and output work. It can change scheduling and feedback decisions.
Collections on different heaps can overlap. Their summed pause time is
neither whole-process downtime nor a request latency percentile. Compare
collection counts and throughput alongside the pause distribution before
choosing a target.

## Measurements in 0.34

Two runs used the same Apple M5 Pro, executable and input with ten
timed processes per arm and 131,072 arrays per job. Use the command
above with `--rounds 10`. Throughput is in millions of arrays per
second. The two raw reports include independent pause traces.

| Runner | Policy | Collections | P99 µs | Maximum µs | Million arrays/s |
| --- | --- | ---: | ---: | ---: | ---: |
| [Host](../benchmarks/results/native-0.34/gc-macos-arm64-1.json) | Control | 336 | 327.83 | 384.04 | 40.38 |
| Host | Feedback | 1,230 | 154.29 | 298.83 | 42.61 |
| Host | Cache | 336 | 258.71 | 312.00 | 43.40 |
| Host | Combined | 2,694 | 42.88 | 89.46 | 106.00 |
| [Workspace](../benchmarks/results/native-0.34/gc-macos-arm64-2.json) | Control | 336 | 126.96 | 142.88 | 51.56 |
| Workspace | Feedback | 699 | 94.88 | 154.67 | 52.28 |
| Workspace | Cache | 336 | 144.00 | 176.25 | 54.80 |
| Workspace | Combined | 2,688 | 22.13 | 35.00 | 142.06 |

Combined throughput rose 162.49% and 175.54% over each control. The
smaller starting budget and reuse work together here. Workspace
feedback made no further budget changes in the combined trace.
Caching alone raised P99 in that run. The host maximum exceeded 50 µs
even with both options. These results cover short-lived arrays of a
single size. Mixed lifetimes, shared storage, memory pressure and
application-level request latency need independent measurements.

## Historical 0.33 run on macOS arm64

The [raw report](../benchmarks/results/native-0.33/gc-macos-arm64.json)
covers one Apple M5 Pro run with 131,072 arrays per job, one warmup and
six throughput samples per arm. The event traces use separate processes.

| Target | Collections | P99 µs | Maximum µs | Million arrays/s |
| --- | ---: | ---: | ---: | ---: |
| Disabled | 336 | 1,049.42 | 1,801.92 | 34.94 |
| 50 µs | 971 | 231.67 | 746.46 | 32.80 |

The adaptive profile showed 134 budget decreases and 129 increases.
P99 fell but exceeded the requested target. Median throughput fell
6.12%. This sample illustrates the trade-off under host load. It does
not support enabling feedback by default.
