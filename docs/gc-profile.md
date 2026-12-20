# Managed heap profiles

Set `CSXX_GC_PROFILE` to a **new file path** when running a native program.
The runtime writes a JSON document at normal exit. Program output stays on
stdout. A separate `CSXX_GC_STATS=1` still reports the initial heap on stderr.

From an extracted SDK or checkout on macOS or Linux, run

```sh
csxx build examples/Async --release
CSXX_GC_PROFILE=async.json examples/Async/bin/Release/Async
```

In PowerShell, use

```powershell
csxx build examples/Async --release
$env:CSXX_GC_PROFILE = "async.json"
try { .\examples\Async\bin\Release\Async.exe }
finally { Remove-Item Env:CSXX_GC_PROFILE }
```

The runtime opens the file exclusively at first allocation. It warns on stderr
and continues without profiling if the path already exists or creation fails.
Use a distinct path per process. Check the exit code and parse the entire
file before interpreting results. An interrupted or failed write may leave
an incomplete file.

## Pause feedback

With [pause feedback](gc-pause.md) enabled, individual collection records
include `next_budget_bytes` and `next_threshold_bytes`. The former follows
the logical task across suspension. The latter includes the live set.
A target in microseconds is a tuning input. A collection still scans
all reachable objects on the owning thread and can exceed the target.

Enabling [task array reuse](gc-pause.md#task-array-reuse-in-034) adds the
top-level `task_array_reuse_limit_bytes` to both schemas. Schema 1 records
`task_array_retained_bytes` after each sweep, always zero for the main
heap. Schema 2 records `max_task_array_retained_bytes`, the largest of
these samples. The existing free list maxima, trims and process counters
include both the small-object and task array caches.

## Bounded profiles for long runs

In 0.26, set `CSXX_GC_PROFILE_MODE=summary` alongside the output path to
collect a fixed-size set of counters. Use a graceful shutdown so that
the runtime can join workers and write the totals.

```sh
CSXX_GC_PROFILE=summary.json CSXX_GC_PROFILE_MODE=summary examples/Async/bin/Release/Async
```

Schema 2 keeps the same `object_header_bytes`, `heap_count`, `totals` and
`byte_pool` as schema 1. The `events` array stays empty, including for
asynchronous file and HTTP work. The runtime retains counters per outstanding
heap and merges them on disposal. The output size depends only on the number
of digits in the counters. It provides no live samples during the run.
Omit the mode or choose `events` for the full schema 1 timeline.

| Additional schema 2 field | Meaning |
| --- | --- |
| `max_heap_bytes` | Largest logical managed byte count observed in any **one** heap. |
| `max_live_after_gc` | Largest survivor size of any single sweep, or zero without a collection. |
| `max_retained_bytes` | Largest free list size of one heap, sampled after sweeps. |
| `max_task_retained_bytes` | Same maximum limited to task heaps. |
| `trimmed_bytes` | Sum of free list bytes released before waits and on task detach, including completion. Final disposal of the main heap is excluded. Repeated trims can exceed any individual cache limit. |
| `reuse_limit_bytes`, `task_reuse_limit_bytes` | Effective main and task limits after stress mode overrides. |
| `process_reuse_limit_bytes` | Optional combined limit for all free lists. `null` means only the per-heap limits apply. Stress mode reports zero. |
| `peak_process_retained_bytes` | Maximum bytes reserved simultaneously across those free lists, including insertions and trims in progress. |
| `final_process_retained_bytes` | Outstanding reservations after the main cache is released and workers have joined. This must be zero on normal exit. |
| `process_reuse_denied_bytes` | Cumulative size of otherwise eligible blocks freed because the combined budget lacked space. The same capacity may be denied many times. |
| `pause_ns`, `safepoint_wait_ns` | Histograms across all completed collections. The corresponding fields under `totals` still contain time sums. |

Each histogram includes `upper_bounds`, `counts` and the exact `max` sample.
Each count covers durations strictly above the previous bound through the
current bound inclusive. The first bucket counts zeros. The final bound is
`18446744073709551615` (unsigned 64-bit maximum). Use an integer-capable
JSON reader. Counts sum to `totals.collections`. With no samples all counts
and the maximum are zero. For a percentile, accumulate counts until reaching
the desired rank. The smaller of that bucket's upper bound and `max` is an
upper estimate. Use schema 1 to compute exact sample percentiles.

## Controlling small-object reuse

The runtime reads these decimal settings at initial heap setup. Invalid
values fail with a diagnostic. All byte limits include object headers.

| Variable | Default | Range and behavior |
| --- | ---: | --- |
| `CSXX_GC_REUSE_BYTES` | 1048576 | 0 to 1048576 bytes on the main heap. Zero disables its free lists. |
| `CSXX_GC_TASK_REUSE_BYTES` | 0 | 0 to 65536 bytes per running task. Suspended tasks retain no free list. |
| `CSXX_GC_TASK_ARRAY_REUSE_BYTES` | 0 | 0 to 1048576 bytes per running task, shared across eligible array sizes above 128 bytes. |
| `CSXX_GC_PROCESS_REUSE_BYTES` | unset | 0 to 16777216 bytes shared by all free lists. Zero disables free list caching on every heap. |
| `CSXX_GC_TRIM_ON_WAIT` | 0 | In task-enabled programs, 1 releases the main free lists when entering a wait on a pending job. A job can finish before the thread actually sleeps. |

For example, allow up to 256 KiB on the main heap and 64 KiB on each
running task, subject to a combined 320 KiB ceiling across the process.

```sh
CSXX_GC_REUSE_BYTES=262144 CSXX_GC_TASK_REUSE_BYTES=65536 \
CSXX_GC_PROCESS_REUSE_BYTES=327680 CSXX_GC_TRIM_ON_WAIT=1 \
CSXX_GC_PROFILE_MODE=summary CSXX_GC_PROFILE=bounded.json \
examples/Async/bin/Release/Async
```

Each insertion has to fit both the local and combined limits. Heaps
reserve bytes as needed. A full budget frees the block immediately.
The reservation ends when a block is reused or released. There is no
minimum per heap, so an idle main heap can leave workers little room.
The process limit and summary mode each enable atomic accounting. With
both disabled, the runtime uses only local counters for these lists.

The original small-object cache accepts swept strings, instances and
private arrays up to 128 bytes. The separate task array cache accepts
eligible private vectors through 1,024 bytes.
Reallocation matches exact sizes, resets identity and initializes the new
contents. Arrays with outstanding aliases on other heaps, array proxies,
pooled storage and resource handles follow their normal disposal paths.
Task free lists are local to one uninterrupted run. Workers release them
before lending their thread during synchronous waits, on suspension and
on completion. Live roots and transferred results retain their usual lifetime.
Final task sweeps skip cache insertion.

These knobs cap dead storage on free lists, independently of live heaps
and the [shared byte pool](#shared-byte-pool). Combining task array reuse
with feedback also lowers the maximum task allocation budget when the
array limit is below 1 MiB. Waiting
can trade extra allocator work for lower retention. There is no background
idle timer or guaranteed RSS drop after a trim. The host allocator may keep
pages. `CSXX_GC_STRESS=1` disables all free lists and the byte pool cache.
See the [request-log comparison](performance.md#small-object-reuse-in-026)
for a measured example.

## Schema 1

The document contains `schema`, `object_header_bytes`, `heap_count`, `events`
and `totals`. Starting in 0.22, `byte_pool` summarizes the process-wide buffer
pool. Events from different tasks can interleave. Group by `heap_id`,
which identifies an ownership domain within this process. Heap 0 belongs to
the entry thread. A scheduled task keeps its own ID across suspension and
worker changes. Operations that only notify an existing heap, such as a
group signal, have no separate heap. A channel promise that produces a new
managed result or exception graph does have one.

Native task-group notifications can [request a GC poll](tasks.md#task-allocation-pressure)
even below the managed heap threshold. The profile counts the managed
group and its input snapshot. The native job, signal and observer slots
are excluded from `allocated_bytes` and `peak_bytes`.

Starting in 0.23, an asynchronous HTTP accept adds a separate
[`type = listener` event](listener-profile.md) for the request lifecycle.
Its `heap_id` identifies the accept job. Count only `type = heap` events
when reconciling `heap_count` and the managed byte totals.

Each `type = heap` event records a final summary. The runtime merges a task
once, when its result is adopted or discarded. The initial heap records
its final state just before shutdown. Background work can finish later.
`totals` sums the following counters across the heap summaries.

| Counter | Meaning |
| --- | --- |
| `alloc_count`, `allocated_bytes` | Logical managed object count and bytes, including headers, input copies and allocations served from the reuse cache. Read-only literals are excluded. |
| `payload_bytes` | Bytes after subtracting the common object header for each allocation. Type-specific metadata, padding and string sentinels remain included. |
| `fresh_bytes`, `reused_bytes` | Bytes requested from the C allocator and bytes served from heap-local free lists or the shared byte pool. The C allocator may recycle its own storage. |
| `retained_bytes` | Bytes still held on heap-local free lists before shutdown. Those objects were already counted as reclaimed. The shared byte pool reports its own retention separately. |
| `reclaimed_bytes`, `disposed_bytes` | Logical bytes removed by sweeps and remaining owned bytes released on heap disposal, respectively. |
| `transferred_in`, `transferred_out` | Bytes of already allocated result or exception graphs adopted across heap boundaries. A graph can move through several tasks. |
| `collections`, `roots_scanned` | Number of collections and compiler root frame slots visited, including null slots. Pending exceptions, final worker results and child references are traced separately from this slot count. |
| `pause_ns`, `safepoint_wait_ns` | Sums of per-collection elapsed times. Tasks can overlap, so these sums can exceed process duration. |

Only heap summaries have `peak_bytes`. This is the largest logical managed
heap size observed for that owner, including results it adopted. The runtime
does not compute a simultaneous global peak. Adding peaks from different times
would overstate memory use. Collect peak RSS separately with the
[log workload](../benchmarks/workload.py) or an OS tool. These counters exclude
native resource storage and open handles, allocator overhead, thread stacks
and reference-counted storage after its managed owner leaves the heap.

Every `type = collection` event reports `live_after_gc`, `reclaimed_bytes`,
`roots_scanned`, `pause_ns` and `safepoint_wait_ns` for that sweep. The pause
measures wall time from collector entry to completion before writing the event.
The wait starts at the first request and includes any task suspension until
the collector starts. A final worker sweep without a request records zero wait.
A request still outstanding at exit has no completed sample. Time uses the
platform monotonic clock. A zero duration can also reflect timer resolution.

## Shared byte pool

The top-level `byte_pool` object covers `ArrayPool<byte>.Shared` and the
arrays backing `MemoryPool<byte>.Shared`. A task can rent an array, another
task can return it, and an I/O worker may release the last proxy. The
runtime records these counters across the whole process. Array sizes
include headers and any extra capacity from bucket rounding.

| Counter | Meaning |
| --- | --- |
| `rent_count` | Successful rentals, including empty and uncached requests. |
| `return_count` | Successful returns, including the first disposal of a pooled memory owner. Rejected returns and repeated disposal are excluded. |
| `hit_count`, `hit_bytes` | Rentals and bytes served by the shared cache. These bytes are already in `totals.reused_bytes`. |
| `cached_count` | Cumulative insertions after return and final release. Capacity limits can prevent an insertion. |
| `retained_bytes` | Bytes cached after shutdown drains workers and before the cache is freed. |
| `peak_retained_bytes` | Largest simultaneous cache size, bounded by 4 MiB. Active rentals and outstanding leases are excluded. |

Use `hit_count / rent_count` for the share of all rentals served from the
pool when `rent_count` is positive. The number of cached arrays at shutdown
is `cached_count - hit_count`. Clearing on return waits until all aliases
and I/O proxies have released the storage. With `CSXX_GC_STRESS=1` the
runtime still counts successful rentals and returns but disables caching.

## Check the accounting

For each heap and for the totals, the following identities hold.

```text
allocated_bytes = fresh_bytes + reused_bytes
allocated_bytes = payload_bytes + alloc_count * object_header_bytes
allocated_bytes + transferred_in = reclaimed_bytes + disposed_bytes + transferred_out
```

The process totals also satisfy `transferred_in = transferred_out`. A cached
result read twice transfers once. Discarding an unobserved graph increases
`disposed_bytes` on its owner. The [integration tests](../tests/gc_profile.rs)
check these identities for sequential and overlapping tasks, errors, suspended
calls, abandonment and channel cancellation. Straight-line allocation followed
by deep recursion checks that temporary roots survive the first allocating loop.

To inspect pause distributions in Python, use the collection events directly.

```python
import json
from math import ceil

with open("async.json", encoding="utf-8") as stream:
    profile = json.load(stream)
assert profile["schema"] == 1
print(profile["totals"])
for field in ("pause_ns", "safepoint_wait_ns"):
    samples = sorted(e[field] for e in profile["events"] if e["type"] == "collection")
    if samples:
        print(field, {p: samples[ceil(p * len(samples) / 100) - 1] for p in (50, 95, 99)})
```

For a fixed input, divide `totals.allocated_bytes` by the number of verified
records to estimate logical bytes per record including startup and output.
Use matching inputs and outputs for comparisons. Profile a separate run from
the timing trials. Recording events adds file I/O and synchronization, and
large stress runs can generate substantial files. The normal path performs
no profile I/O or timestamp collection. To test with more frequent collections,
set `CSXX_GC_STRESS=1`. A collection still requires a [safepoint](memory.md).
