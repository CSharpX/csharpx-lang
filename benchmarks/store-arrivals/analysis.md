# Reconstruct fixed-rate write latency

Run [the analyzer](../analyze_store_tail.py) from the repository root with
Python 3.11 or later. It reads one or more schema 1 [fixed-arrival
reports](README.md), directories of JSON files or ZIP archives. It never
extracts an archive, launches a service or modifies a report. Choose a new
output file outside the input directories. Each input JSON may be up to 64 MiB.

```sh
python3 -B benchmarks/test_analyze_store_tail.py
python3 -B benchmarks/analyze_store_tail.py target/writes.json --timeline --output target/tail.json
python3 -B benchmarks/analyze_store_tail.py target/run1.json target/run2.json --pool
python3 -B benchmarks/analyze_store_tail.py target/candidate-120s.json --gate-1200
```

First run `store_arrivals.py --verify` with the matching application and
compiler. The analyzer checks internal evidence, including the schedule,
per-client intervals, unique acknowledgments, summary and gate replay,
drain counts, recorded SQLite integrity, input digest and optional SQL
overlap. It accepts historical driver and source digests. Only the matching
source replay can verify those against a checkout. Neither offline step
can inspect the original database or recover HTTP response bodies.

## Read a trial

The derived JSON has its own `schema=1`. Each entry in `trials` identifies
the input by its file name and SHA-256. The first 16 hexadecimal digits form
the `run_id`. Use the full digest to match sidecars. The analyzer also
rejects reformatted copies with the same clock origin, seed and rows. The report includes the analyzer digest, settings,
source, driver, compiler, binary and workload digests. Timestamps are integer
nanoseconds relative to the trial's monotonic `epoch_ns` at `clock_hz=1000000000`.

| Field in `latency` | Per-request duration |
| --- | --- |
| `release_lag` | Scheduler wakeup, release minus due |
| `pickup` | Waiting for a client and preparing the request, issue minus release |
| `dispatch_lag` | Issue minus due |
| `issued_latency` | HTTP round trip, response end minus issue |
| `scheduled` | End-to-end latency, response end minus due |

The analyzer takes differences per request, then reports the median and
nearest-rank P95, P99 and P99.9 in milliseconds. Each series includes its
maximum and counts and fractions strictly over 100, 250 and 500 ms.
`worst_sample` gives the original row with the highest scheduled latency.
Different percentiles may represent different requests. A slow service can
keep clients busy and increase pickup time.

- `queue` tracks Q, accepted releases minus issues. `inflight` tracks I,
  issues minus responses. Events sharing a timestamp take effect together.
  Q includes client preparation. `peak_counts` lists cumulative accepted
  releases, issues and completions immediately after the first global peak.
  `above_120_ns` and `above_600_ns` sum time strictly above each threshold.
  `longest_nonempty_ns` measures the longest continuous interval with Q > 0.
- `first_clear_ns` measures time from the peak until Q first reaches zero.
  For a peak above 60, `recovery_ns` measures time from the peak to the
  start of the first continuous second with Q ≤ 12. A short observation
  ends with `recovery="unconfirmed"` and a null duration. A peak of 60 or
  less yields `not_required`. Neither measure extrapolates past the final
  response.
- `occupancy_ns[i]` gives total time with i requests in flight from time
  zero through the last event. The weighted sum equals the total issued
  request duration. Window averages integrate exact interval intersections.
- `windows_100ms` and `windows_500ms` use half-open intervals. Latency
  cohorts use due times, while throughput uses response ends. Each
  window counts releases, issues, completions and drops at their own
  timestamps. The last window may be partial to include drain events.
  `--timeline` also prints cumulative counts strictly before each 500 ms
  window end. The first three consecutive 100 ms window ends with Q > 60
  trigger a time-ordered event excerpt from two seconds before the third
  boundary until four seconds after it, clipped to the trace.
- `worst_3s` minimizes completion count across **all** full three-second
  windows inside the planned duration. A count can fall only as the left
  edge passes a completion. The search checks time zero and one nanosecond
  after each completion. Trials shorter than three seconds have no result.
  `reference_window` separately describes [4.5, 7.5) seconds when available.
- SQL timing includes serial one-write warmups. For these insert-only
  trials, measured commits equal total commits minus the client count.
  Retained SQL rows cover only the slowest 32 calls per category. The
  reference window selects COMMIT start times after subtracting `epoch_ns`.
  Overlap alone cannot attribute a slow response to a specific transaction.

## Decisions

The analyzer retains individual verdicts and failures even when another
input is invalid. `ok` means the trial passed the enabled checks.
`over_budget` preserves all measurements when a recorded timing limit or
the optional gate fails. `invalid` covers failed runs, missing evidence,
malformed reports and duplicate report digests. A verified accounting of
drops yields `incomplete`. Its queue, occupancy and throughput remain
available, with latency ranks suppressed. The command fails on all three
non-OK states by default. `--allow-drops` accepts only the last case for
exploration with no active gate. `counts` and `failure_fraction` still
count those trials. Check `errors` and the overall `passed` flag as well.

`--pool` combines raw durations across complete trials, preserving the
worst trial per scheduled tail percentile. Matching settings, source,
compiler, input, driver, platform, Python and redacted database placement
are required. Rebuilds can produce distinct binary hashes, which remain
visible per trial. Use a single host and volume per series. The recorded
platform and drive label cannot establish physical machine or device
identity. A pooled value never overrides a failed round.

`--gate-1200` checks the proposed single-trial budget for the selected
Windows host and persistent volume. Every supplied trial must satisfy all
of the following.

- 1,200/s for 120 seconds, 32 clients, 64 slots, 4 workers, backlog 1,200,
  SQLite tracing enabled and passive maintenance disabled.
- All 144,000 writes verified, no drops or faults and at least 1,194
  completions/s including drain time.
- Scheduled P99 ≤ 100 ms and P99.9 ≤ 150 ms, dispatch P99 ≤ 75 ms.
- Q peak ≤ 120. Above 60, sustained recovery must start within one second
  of the peak and be fully observed.

This checks the numerical criteria per trial and rejects the writer
probe. Use the original driver for acceptance. Schema 1 cannot identify
additional client-side instrumentation. Host and storage selection,
repeated comparisons, 400/s and CRUD protection, GC stress, durability
and restart verification remain separate release checks.

## Reproduce the Windows probes

[The fixture](history-1200.json) pins individual SHA-256 digests and
metrics for four 15-second probes at commit `1f771df`. Retain the
[original archive](https://github.com/CSharpX/csharpx-lang/actions/runs/49889852849/artifacts/17044073238)
separately before artifact expiration. The fixture alone cannot recreate
the event streams. The command accepts the full archive or the four
unmodified JSON files under their original names.

```sh
python3 -B benchmarks/analyze_store_tail.py store-arrivals-windows-2025.zip --check-history
```

| Probe | Scheduled P99 / P99.9 (ms) | Q peak | Writes over 100 ms | Fewest completions in 3 s |
| --- | ---: | ---: | ---: | ---: |
| baseline-1 | 86.39 / 116.43 | 115 | 109 | 3,466 |
| candidate-1 | 636.23 / 667.38 | 782 | 4,083 | 2,880 |
| candidate-2 | 27.26 / 39.51 | 21 | 0 | 3,558 |
| baseline-2 | 31.66 / 42.04 | 25 | 0 | 3,556 |

In candidate-1, pickup P99 was 609.033 ms and issued latency P99 was
59.749 ms. During [4.5, 7.5) seconds, 3,598 requests were released,
2,957 issued and 2,957 completed. Mean occupancy was 31.978 of 32.
The worst rolling three seconds started at 4.776037901 seconds and
averaged 960 completions/s. Q stayed above 120 for 3.115 seconds in
total. The first sustained low interval began 579.171 ms after the peak
and the first zero followed at 585.242 ms. Baseline-1 reached zero but
ended too early to confirm sustained recovery. None of these short probes
can pass the 120-second gate.
