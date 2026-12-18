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

## Lower bounds from a single WAL sync

For each selected batch with **one** WAL xSync of duration W, the call must
start by `last_ns - W` and end no earlier than `first_ns + W`. The stall's
`single_sync_floor` reports those limits as `start_ns` and `end_ns`. It is
`null` for multiple calls or an empty interval. Shorter calls can fit in
several disjoint locations within the VFS window.

Only requests with an actual release strictly between the limits count.
A deadline inside the interval followed by a release at or beyond the end
contributes zero. Distinct offers sharing a release timestamp count once
each. Replay checks that each counted write belongs to a later batch and
that its response came after the current writer finished COMMIT.

- **Scheduled response time** runs from deadline to response. The single
  writer cannot commit a later write during this sync, so the response time
  is at least `end_ns - release_ns`. This excludes any release lag.
- **Pending requests** immediately before `end_ns` number at least
  `max(0, releases - clients)`. All counted requests are outstanding then,
  and each client can have only one in flight. Compare `pending` with
  `observed_before_end.pending` at the preceding nanosecond.

The top-level `single_sync_floor` takes the largest pending bound across
eligible batches. Its `scheduled` distribution combines the response bounds
from all disjoint intervals and assigns zero to every other measured offer.
P99 and P99.9 use the full run's nearest ranks. A zero bound leaves that
rank unconstrained. Replay compares both ranks and the maximum with
`observed_scheduled` and rejects contradictory evidence.

These inequalities apply only to the recorded releases, client count and
serial writer. They neither simulate a faster sync nor predict the effect
of changing the writer or storage device.
