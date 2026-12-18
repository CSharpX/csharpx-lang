# Replay paired fixed-rate writes

Use [store_paired_arrivals.py](../store_paired_arrivals.py) with the original
[fixed-arrival reports](README.md) from a designated Windows host. The
replay works offline on any supported host. It hashes the supplied compiler
without executing it.

## Freeze the plan before collecting data

A is the baseline StoreApi directory and B is the candidate. Keep the
compiler, router, release flags, driver, host, Python version and custom
database volume fixed. Preserve the source directories, compiler and
original report hashes. Run each trial in a fresh process and database
using the same durability policy. Keep the two measurement periods on
the same clock across one boot.

| Period | Files 01–08 at 1,200 writes/s | Files 09–12 at 400 writes/s |
| --- | --- | --- |
| First | ABBA BAAB | AB BA |
| Second | BAAB ABBA | BA AB |

Use one directory per period. Name the first two reports
`01-A-1200.json` and `02-B-1200.json` in the first directory. The second
directory begins with `01-B-1200.json` and ends with `12-B-400.json`.
Retain failed trials. Place unrelated JSON outside both directories.

Each trial lasts 120 seconds with 32 clients, 64 slots, 4 workers,
a backlog of one second of offers, `--sqlite-tail` and no passive
checkpoint worker. Use the same [driver](../store_arrivals.py) for
every trial. Keep writer instrumentation out of performance runs.

## Check the evidence

From the repository root, supply the two StoreApi directories directly.
Use a fresh output path outside the input directories.

```sh
python3 -B benchmarks/store_paired_arrivals.py target/first target/second \
  --baseline target/baseline/examples/StoreApi --candidate examples/StoreApi \
  --compiler target/original/csxx.exe --output target/paired-result.json
```

Use `python` on Windows. On the original host add `--database-dir PATH`
to compare the redacted placement with that directory. The replay checks
the recorded drive, relative event sequences, chronological intervals,
source and driver hashes, scheduling, acknowledgments, SQLite counters,
and trace overlap. Copies of the same relative due, release, issue and
completion times are rejected even if the clock origin or client and note
IDs change. Concurrent requests may finish out of order. A reply with a
larger note ID cannot precede the issue of a smaller ID on the serial
writer. Each trial records its binary digest separately as
fresh builds can embed different timestamps.

- **Exit 0** means both periods met the fixed-arrival criteria. Every
  trial must be complete. Each high-rate B trial must meet the
  [single-trial budgets](analysis.md#decisions) independently. At 400/s,
  B's pooled scheduled P99 and P99.9 must each be at most 10% above A.
- **Exit 1** preserves a diagnostic verdict for a budget miss, a dropped
  arrival or partial coverage. To inspect a series in progress, supply
  only a contiguous prefix of the plan. Finish the first period before
  adding the second. No rate with an unpaired or dropped trial is pooled.
- **Exit 2** indicates an invalid input or output request. Examples
  include a missing intermediate file, mismatched compiler, changed
  settings, a failed integrity check or an existing output file.

The verdict includes per-trial queue peaks, recovery, dispatch and
scheduled latency, high-rate candidate failure counts, worst trial names
and nearest ranks pooled from individual scheduled durations. An
over-budget complete round remains in the pool. A pooled value cannot
override a candidate's failed high-rate budget.

Recorded metadata cannot authenticate a physical disk, prove the
independence of the two periods or reconstruct the original database.
Keep separate evidence for [mixed CRUD](../store_crud_gate.py), GC,
resource limits, recovery and durability before making release claims.

For the mixed CRUD comparison, pass `--windows-volume` to
`store_crud_gate.py` with the original baseline root and both paired
reports. This requires Windows metadata, a custom database location with
a drive letter and distinct StoreApi sources without the writer probe.
The verdict records `windows_volume_required`. Omit the flag for A/A
noise checks or general cross-platform replay. Neither mode identifies
the physical device from a drive letter.
