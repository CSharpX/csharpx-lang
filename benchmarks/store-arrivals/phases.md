# Slice StoreApi writer time

Use this diagnostic to compare writer activity with HTTP completions in
the same window. **Exclude probe results from performance rankings.**
Confirm any change with both probes disabled.

```sh
python3 -B benchmarks/test_store_phases.py
python3 -B benchmarks/store_phases.py target/writer/W1.json --output target/writer/W1.phases.json
```

First [capture the writer probe](writer.md). Keep `W1.writer.json` beside
the original arrival report. The analyzer runs the writer's source, clock,
batch, SQL and response checks before [rebuilding HTTP windows](analysis.md).
An adjacent `W1.client.json` is also verified if present. Use
`--client-sidecar PATH` for a different [client probe](client.md) path.
The output must be a new file. A failed replay prevents output. A trial
with dropped arrivals keeps its diagnostic data and returns a nonzero exit.

## Read the result

`total`, `worst_3s` and `windows_100ms` use half-open time intervals in
nanoseconds relative to `epoch_ns`. The worst three seconds minimize
completed HTTP responses over the full scheduled load. Runs shorter than
three seconds have a null `worst_3s`. Warmup batches are excluded.
The total spans the same interval as all HTTP windows combined. If the
writer finishes recording a reply after that interval, `after_http`
contains the remaining writer time. It is otherwise null.

Each entry in `phase_ns` sums the actual intersection with the window.
For example, a COMMIT spanning two windows contributes time to both.

For a [storage trace](writer.md#time-sqlite-file-calls), each window also
reports `storage_by_commit_start`. This assigns the complete file call
counts, durations and enclosing COMMIT to the window containing its start,
exactly once. A call can extend beyond the window. `remaining_ns` is the
COMMIT time outside recorded file calls. `slowest` identifies the longest
COMMIT that started in the window and its own call breakdown. It is null
when none started. To investigate a queue peak, check preceding windows
for a call still running at the peak. Use `phase_ns` for time intersections.

| Phase | Interval |
| --- | --- |
| `pre_begin` | First command through BEGIN, excluding the optional wait |
| `wait` | Start through return of the optional delay, including rejected attempts |
| `begin` | BEGIN call |
| `sql` | End of BEGIN through start of COMMIT, including changes and savepoints |
| `commit` | COMMIT call |
| `pre_reply` | COMMIT return through start of publishing replies |
| `reply` | Publishing all replies |
| `gap` | End of replies through the next recorded first command, including idle time |

The phase sum equals `covered_ns`. `coverage` is `full`, `partial` or
`none`. No coverage produces a null `phase_ns`. Time before the first
retained command or after the last recorded reply is `uncovered_ns`.
`intersects_lost_prefix` flags windows that reach into overwritten
measurement history. Unobserved periods cannot establish inactivity.

Whole batch counts use COMMIT start to match the writer sidecar. A
window can have COMMIT time without a new batch. `full_batches` counts
groups reaching capacity. `ready_gt_16` counts decisions where the writer
observed at least 17 complete commands. `count_ge_17` counts actual groups
of that size and stays zero under the 16-command limit.
`queued_17_before_commit` uses the audited ID sequence to count cases
where the producer recorded publishing the seventeenth command strictly
before COMMIT. That observation can follow the earlier decision snapshot.
A producer may also sample late. Neither count predicts the speed of a
larger batch. Check `wait_attempts`, `timer_rejections`, total wait time
and consecutive windows before interpreting the capacity limit.
