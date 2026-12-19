# Compare GC pause targets

`CSXX_GC_TARGET_US` controls per-heap collection feedback in native
programs. The default value `0` keeps a fixed 1 MiB allocation budget.
Values from 1 through 1,000,000 select a target in microseconds. A target
is a scheduling hint. An individual pause can exceed it.

Each logical heap starts with a 1 MiB budget. An observed pause above
the target halves that heap's budget, down to 64 KiB. A positive pause
below half the target doubles it, up to 1 MiB. Intermediate samples,
exact boundary values and zero durations leave the budget unchanged.
Stress GC disables feedback. A task keeps its own budget when it resumes
on another worker.

The next threshold is the number of surviving bytes plus the larger of
that count and the new budget, saturating at the largest representable
size. A large live graph can therefore outweigh the budget. Allocation
requests a collection at a compiler safepoint. This policy places no hard
limit on live memory, RSS or the time before a safepoint.

## Run the comparison

From a checkout with Python 3.11 or later, Clang and a built compiler,
choose a new report path for each run.

```sh
python3 -B benchmarks/gc_pause.py --compiler target/release/csxx --target-us 50 --rounds 6 --iterations 131072 --output target/gc-pause.json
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

The two arms use the same executable and runtime settings except for
`CSXX_GC_TARGET_US`. The control always uses zero. The adaptive arm uses
`--target-us`, defaulting to 50. The driver clears inherited `CSXX_GC_*`
settings, disables stress mode and enables parallel worker startup.

* **Throughput** uses one unmeasured warmup per arm followed by an even
  number of alternating pairs. Each sample includes process launch,
  worker startup, all jobs, printing and shutdown. Divide total arrays
  by median elapsed time to obtain arrays per second. A negative
  `throughput_change_percent` means the adaptive arm was slower.
* **Pauses** come from one separate [event profile](gc-profile.md#schema-1)
  per arm. The driver pools individual collections across heaps, reports
  the nearest-rank P99 and maximum, and checks managed byte accounting.
  It replays each heap's budget independently and verifies the adaptive
  events' `next_budget_bytes` and `next_threshold_bytes`. Budget changes
  count actual decreases and increases. Repeated hits at a limit do
  not count as changes.
* **Smoke mode** fixes two rounds and 8,192 arrays per job. It checks
  correctness and profile structure. With fewer than 100 collections
  P99 equals the maximum. Use longer runs and multiple repetitions for
  performance conclusions.

Keep the JSON report for the source, compiler and binary hashes, raw
elapsed times and both complete profiles. Event tracing adds clock reads,
locking and output work. It can change scheduling and feedback decisions.
Collections on different heaps can overlap. Their summed pause time is
neither whole-process downtime nor a request latency percentile. Compare
collection counts and throughput alongside the pause distribution before
choosing a target.

## One eight-task run on macOS arm64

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
