# StoreApi writer diagnostics

Use [store_writer_probe.py](../store_writer_probe.py) to investigate whether
optional waits, SQLite transactions or gaps between groups coincide with a
drop in write throughput. The probe builds a private copy of StoreApi and
runs the [fixed-arrival driver](../store_arrivals.py) against it. It leaves the
example, runtime, durable commits and 16-command limit unchanged.

This probe supports the default wait policy. Its generated application
rejects `--steady-wait`. After a ring wrap, the last 16 commits alone
cannot establish whether the experimental policy had already enabled
waiting. Interpreting that state as timer cooldown would distort the trace.

## Capture and replay

Build the release compiler first. From the repository root, use a fresh
output name for every trial. Windows runs require Python 3.11 or newer and
use `target/release/csxx.exe` by default.

```sh
python3 -B benchmarks/store_writer_probe.py --rate 1200 --seconds 15 --clients 32 --slots 64 --workers 4 --backlog 1200 --run-id W1 --output target/writer/W1.json
python3 -B benchmarks/store_writer_probe.py --run-id W1 --verify target/writer/W1.json
python3 -B benchmarks/test_store_writer_probe.py
```

- The first file is a schema 1 arrival report. Its source hashes cover
  generated CSharpX sources. Replay through this wrapper at the same revision
  to reconstruct them and run the original accounting and SQLite checks.
  Pass `--compiler PATH` on replay to check its digest.
- `W1.writer.json` contains the writer data. It includes the original report's
  SHA-256, a run ID derived from the first 16 hex digits, the optional
  `--run-id` label in `trial`, and digests of the probe and native helper.
  Keep both files together. Use `--database-dir` to select an existing
  database parent for capture or verify its placement on replay.
- If writer validation rejects decoded events, the command fails and
  preserves the integer records with schema `store-writer-rejected-v1`.
  Such a file cannot pass the standard replay.
- For an optional joint run, supply
  `--client-sidecar target/writer/W1.client.json` to both commands.
  See [client diagnostics](client.md). Measure each probe separately first.
- SQLite tail tracing is always on. The automatic checkpoint policy stays
  enabled. Explicit background checkpointing is off. The driver audits
  HTTP responses, persisted notes and database integrity. Drops keep
  `complete=false` and fail the command unless `--allow-drops` is present.
  A failed audit or a clock mismatch still fails with that option.

## Time SQLite file calls

Add `--trace-storage` to keep the entire batch history and measure file calls
inside synchronous COMMIT. The same flag on replay requires a storage trace.
Use a fresh directory on the intended volume for the database parent.

```sh
mkdir -p target/volume
python3 -B benchmarks/store_writer_probe.py --trace-storage --database-dir target/volume --rate 1200 --seconds 120 --clients 32 --slots 64 --workers 4 --backlog 1200 --client-sidecar target/writer/S1.client.json --output target/writer/S1.json
python3 -B benchmarks/store_writer_probe.py --trace-storage --client-sidecar target/writer/S1.client.json --verify target/writer/S1.json
python3 -B benchmarks/store_phases.py target/writer/S1.json --output target/writer/S1.phases.json
```

The [extra native helper](../store_sync_probe.c) registers a process-local
[SQLite VFS](https://www.sqlite.org/c3ref/vfs.html) before the first open.
It delegates to the platform VFS, preserving the original flags, return codes,
locks, WAL, automatic checkpoints and FULL synchronization. On Windows it uses
the system copy of winsqlite3. The probe requires a version 3 VFS. Each
thread records calls only between entry and exit of the writer's COMMIT.
The helper never records filenames, byte contents or SQL. It emits the
integers after shutdown of both database tasks.

The v2 writer sidecar adds `storage.columns` and `storage.samples`. Match
each sample to the corresponding batch in order, including warmups.
The first and last times enclose measured calls. The remaining columns
give call counts and elapsed nanoseconds for WAL, main database and other
`xSync` calls and all `xWrite` calls, then the error count. Replay checks
that each sample fits in its COMMIT, with successful writes and WAL sync,
and that the measured durations fit inside the call envelope. Time inside
a file call includes scheduling delays. It cannot identify device latency
alone. Calls before or after COMMIT, such as setup and close, are excluded.

This mode reserves space for 250,128 batches and 250,128 storage samples
along with the existing receipts. The extra timestamps and memory affect
timing. Use an uninstrumented build for acceptance runs.

## Read the timeline

The [native helper](../store_writer_probe.c) stores integers only. The
single writer appends a batch after publishing its replies. Concurrent
handlers reserve separate receipt slots after receiving replies. Neither
path logs request text. The temporary binary file is written only after
the server drains and both database tasks finish.

The default batch ring retains the newest 8,192 groups, including serial warmups.
`overwritten` counts lost groups. The receipt array covers the driver's
maximum 250,000 arrivals plus 128 warmups. A receipt is recorded for each
audited insert. Use `note_id` to join successful HTTP rows. This depends
on the fresh, POST-only workload with consecutive IDs. The first
`settings.clients` IDs are warmups. A batch spans `first_id` through
`first_id + count - 1`.

The numeric arrays use `batch_columns` and `receipt_columns`. Event times
are nanoseconds relative to the same `epoch_ns` as the HTTP rows.
Warmup times are negative. The wrapper checks that Stopwatch runs at
1 GHz, validates the first warmup against the absolute `seed_ns` interval
and first SQL commit, then checks every measured receipt against its
HTTP interval. It also checks retained slow SQL commits against their
enclosing writer phases. Original SQL timestamps are absolute. Subtract
the report's `epoch_ns` before comparing them to events.

- In `receipts`, the interval from `permit_ns` to `acquired_ns` measures
  admission. `queued_ns` is sampled just after the third channel write.
  `received_ns` is sampled on resuming from the pending reply. A consumer
  can run before the producer samples `queued_ns`.
- In `batches`, `first_ns` follows the first complete command. `ready`
  counts that command and all complete triples then buffered. A partial
  trailing command contributes zero. `count` is the final group size and
  can exceed the initial snapshot as new commands arrive.
- `reason` indexes `reasons` in decision order after checking timer
  cooldown, commit history, the saturation guard, capacity, a queue of at
  least 12 and a solitary idle command. Zero means the writer attempted
  the 2 ms delay. `timer` is 0 when skipped, 1 when accepted and 2 when
  rejected. The 4 ms cooldown threshold uses the interval from `first_ns`
  through the timer return, exactly as the application does.
- `begin_ns`, `sql_ns`, `commit_ns` and `committed_ns` mark the start of
  BEGIN, the start of changes and savepoints, and both edges of COMMIT.
  `replies_ns` and `finished_ns` bracket publishing the group's replies.
  The SQL trace covers the nested native operations.

## Interpret 100 ms windows

Windows group whole batches by **COMMIT start** and exclude warmups.
A long commit contributes its full duration to its starting window.
Read client completions separately when assessing throughput. If any
measured prefix was overwritten, `coverage_complete=false` marks affected
windows through the first retained group. Zeros there cannot establish
inactivity.

Each window counts attempts, rejected timers, full groups, committed rows,
decision reasons and group sizes. It sums actual wait, BEGIN, SQL, COMMIT
and reply durations. `max_commit_ns` and `max_ready` are maxima.
`oldest_command_age_ns` is the largest observed lower bound on time spent
queued by a group's first command, clamped to zero when the consumer
sampled first. `next_batch_gap_ns` sums the time from finishing replies
to taking the next complete command. This includes idle periods.
`gap_samples` excludes the final unknown gap. Ages and gaps without samples
are null.

Treat these as diagnostic observations. The private build adds clock reads,
a queue count even on early exits, native storage and a linked C source.
Native sources can also change linker settings. Run repeated unmodified
controls with the same SQLite tracing, workload and database volume to
measure overhead. Confirm any latency gain with the probes off.

## Compare WAL synchronization with another file

For a **diagnostic** run, use two processes on the same host and two
different files on the same volume. The extra writer changes I/O load.
Run [FlushProbe](FlushProbe) in durable mode first, for example for
145 seconds at 20 Hz. While it is running, capture a 120-second
`--trace-storage` trial using the same native SDK and clock. Select a
fresh directory and new output names. Use two terminals in the checkout.

```powershell
csxx build benchmarks/store-arrivals/FlushProbe --release
.\benchmarks\store-arrivals\FlushProbe\bin\Release\FlushProbe.exe durable D:\isolated\T1.bin 145 20 > target\T1.csv
```

```powershell
python -B benchmarks/store_writer_probe.py --trace-storage --compiler (Get-Command csxx).Source --database-dir D:\isolated --rate 1200 --seconds 120 --clients 32 --slots 64 --workers 4 --backlog 1200 --output target\T1.json
```

Wait for both to exit successfully, then run the offline check. Preserve
the original JSON, its `.writer.json` sidecar, the CSV and the compiler.

```powershell
python -B benchmarks/store_volume_overlap.py target\T1.json target\T1.csv --compiler (Get-Command csxx).Source
```

The [replay](../store_volume_overlap.py) checks both inputs and requires
the independent schedule to span the whole arrival run. It reports
measured batches with more than 100 ms in WAL synchronization, excluding
warmups. Slots are zero-based. The count of slow independent flushes
includes only calls wholly inside the measured period. Each VFS sample
records a file-call interval and aggregate time spent in WAL sync.
Intersect that interval with the independent flush intervals and subtract
**all** the remaining file-call time, including gaps. Clamp at zero.
For a batch with multiple overlaps, subtract this uncertainty only once
from the union. A zero lower bound is inconclusive.

Keep the file locations and process start times in the experiment log.
The tool cannot establish common host or volume identity from timestamps
alone. Overlap establishes concurrent elapsed time. Scheduling delays,
filter drivers and device stalls can all contribute. Run the ordinary
fixed-rate comparison separately with the independent probe stopped.
