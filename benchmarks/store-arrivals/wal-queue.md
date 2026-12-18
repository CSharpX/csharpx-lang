# Queue depth around slow WAL synchronization

Replay a [writer capture](writer.md#time-sqlite-file-calls) made with
`--trace-storage`. Keep the original arrival report, adjacent
`.writer.json` sidecar and compiler binary. Use the matching source revision.
The command checks the compiler digest without executing it.

```sh
python3 -B benchmarks/store_wal_queue.py target/writer/S1.json --compiler target/release/csxx --threshold-ms 50 --context-ms 100 --output target/writer/S1.queue.json
python3 -B benchmarks/test_store_wal_queue.py
```

On Windows use `python` and the original `csxx.exe` path. Omit `--output`
for stdout. The command refuses to replace a file. It verifies both original
capture digests against the canonical probe encoding and reruns the writer,
storage and arrival checks. Incomplete runs, missing VFS samples and
overwritten batches are ineligible. The output includes both SHA-256 hashes
for comparison with independently retained evidence.

## Read a stall

The default filter selects measured batches whose **sum of WAL xSync elapsed
times exceeds 50 ms**. Each batch keeps its original one-based ID. Serial
warmups do not count. The report gives the peak over the entire observed
run even if no batch qualifies.

- `pending` counts released requests awaiting issue by the load generator.
  `in_flight` counts issued requests awaiting completion. The writer's
  internal queue and requests still awaiting scheduled release are separate.
- `commit` covers the writer's synchronous COMMIT call. `vfs_window` spans
  the first through last measured file calls inside it, including gaps.
  `vfs` retains the separate WAL, database, other sync and write totals.
- Times are nanoseconds relative to the arrival epoch. Snapshots apply all
  events at the same instant together. Each window gives the earliest peak
  including both endpoint states, time with pending requests and event
  counts after the start through the end. `before` and `after` sample
  100 ms before COMMIT entry and after return by default. A sample outside
  the epoch through final response is `null`. Other batches can overlap
  these offsets.
- The probe records aggregate synchronous time, so the precise WAL intervals
  are unknown. For VFS span E, time with pending requests P and aggregate WAL
  time W, `wal_pending_overlap_ns` ranges from `max(0, P + W - E)` to
  `min(P, W)`. A zero lower bound is inconclusive.

Overlap describes timing on one host. It cannot establish causality, device
service time or power-loss safety. Scheduling delays count toward elapsed
time. Confirm changes with independent uninstrumented controls.
