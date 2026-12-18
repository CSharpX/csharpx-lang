# Count WAL syncs across StoreApi variants

[store_sync_counts.py](../store_sync_counts.py) runs a single fixed-rate
POST workload against a private copy of the selected StoreApi project. It
wraps the synchronous COMMIT with the [SQLite VFS probe](writer.md#time-sqlite-file-calls).
It leaves admission, WAL settings, automatic checkpoints, savepoints and
the reply path in the selected application intact. Use it to compare
policies that the default [writer probe](writer.md) cannot replay.

## Capture and replay

Use Python 3.11 or later and a native release compiler. Run from the
checkout containing `benchmarks`, `tools`, `examples/StoreApi` and
`examples/CSharpX.Routing`. Create a database parent on the intended test
volume first. The driver owns a fresh temporary child for each run. It
refuses to overwrite an existing report.

On macOS or Linux, run the baseline and repeat with a staged project.

```sh
mkdir -p target/sync-data
python3 -B benchmarks/store_sync_counts.py --compiler target/release/csxx --database-dir target/sync-data --rate 1200 --seconds 120 --output target/counts/A.json
python3 -B benchmarks/store_sync_counts.py --compiler target/release/csxx --database-dir target/sync-data --rate 1200 --seconds 120 --verify target/counts/A.json
python3 -B benchmarks/store_sync_counts.py --compiler target/release/csxx --project target/trial/examples/StoreApi --database-dir target/sync-data --rate 1200 --seconds 120 --output target/counts/B.json
python3 -B benchmarks/store_sync_counts.py --compiler target/release/csxx --project target/trial/examples/StoreApi --database-dir target/sync-data --rate 1200 --seconds 120 --verify target/counts/B.json
python3 -B benchmarks/test_store_sync_counts.py
```

On Windows, the same flags work with a Windows compiler and the system
copy of winsqlite3. For a standalone test snapshot in PowerShell, use an
existing `data` directory and the compiler supplied with the snapshot.

```powershell
python -B benchmarks/store_sync_counts.py --compiler .\compiler.exe --project examples/StoreApi --database-dir .\data --rate 400 --seconds 120 --output counts/A400.json
python -B benchmarks/store_sync_counts.py --compiler .\compiler.exe --project examples/StoreApi --database-dir .\data --rate 400 --seconds 120 --verify counts/A400.json
```

Defaults are 1,200 arrivals/s for 15 seconds, 32 clients, 64 slots, four
workers and a backlog equal to the rate. Override them with `--rate`,
`--seconds`, `--clients`, `--slots`, `--workers` and `--backlog`. Keep the
compiler, placement and workload identical across arms. The project
directory must preserve the original StoreApi startup, COMMIT and shutdown
anchors. The fixed driver always uses the checkout's routing sources.
A staged sibling routing library must match them.

## Interpret one report

The command prints the summary and stores a single `store-sync-counts-v1`
JSON file. Keep the original bytes, project, compiler and matching driver
revision. Replay reads the compiler to check its digest without running
it. Omit `--database-dir` for cross-host replay. Supplying it checks only
the recorded placement class and drive letter where available.

- `arrival` contains the [fixed-arrival report](README.md) with the
  generated project hashes. Capture audits every acknowledged row, ID,
  database integrity and complete drain. Drops and faults fail the run.
- `commits` records each group's first ID, write count and surrounding
  timestamps. `storage.samples` contains the corresponding raw VFS record
  in the same order. Both include one serial warmup per client. Times are
  in nanoseconds relative to the arrival epoch. Replay checks consecutive
  IDs, group sizes, HTTP intervals, serial execution, total SQL time and
  the retained native COMMIT samples. Every group must contain a successful
  WAL sync and write.
- `summary` excludes warmups. Compare `wal_sync_calls` at equal `writes`.
  `commits` counts groups and `multi_wal_sync_commits` counts groups with
  several WAL syncs. `max_commit_wal_ns` is the largest **sum** of WAL
  sync durations in any measured group. `scheduled` covers the full time
  from the original deadline to each HTTP response.
- Replay checks the original source, generated helper and driver hashes,
  recomputes the capture digest and summary, and rejects changed or
  noncanonical reports. Retain a separate file hash for independent
  comparison.

These calls exclude work outside COMMIT. The VFS can measure elapsed
call time, including scheduling delays. It cannot establish physical disk
service time or survival after power loss. Instrumentation adds overhead.
Keep these diagnostics separate from [unmodified acceptance runs](series.md).
