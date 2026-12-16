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

## Schema 1

The document contains `schema`, `object_header_bytes`, `heap_count`, `events`
and `totals`. Starting in 0.22, `byte_pool` summarizes the process-wide buffer
pool. Events from different tasks can interleave. Group by `heap_id`,
which identifies an ownership domain within this process. Heap 0 belongs to
the entry thread. A scheduled task keeps its own ID across suspension and
worker changes. Operations that only notify an existing heap, such as a
group signal, have no separate heap. A channel promise that produces a new
managed result or exception graph does have one.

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
