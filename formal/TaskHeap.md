# Task heap handoff and collection

[`TaskHeap.lean`](TaskHeap.lean) follows one task's managed payload across
an ordinary worker job, its detached continuation and its caller. It combines
[heap reachability and sweep](Collector.lean) with Rattle's
[`X86.Lts`](third_party/rattle/X86/Base/Lts.lean) and
[finite-run theorems](third_party/rattle/X86/Proofs/Reachable.lean).
The main safety property is that **after adoption the caller owns exactly
the managed objects reachable from the result or exception**. Merely moving
the root pointer would leave its descendants behind.

## How the model relates to the runtime

The state projects out the child's graph. The caller's unrelated objects
and the native scheduler structures are outside the graph. `child` denotes
the private object list, whether attached to a worker or stored in a job.
`owner` denotes this payload's part of the caller's list. `handle` records
whether the task is still rooted. `cache` records its managed outgoing
references. A caller that waits keeps the returned reference in a root frame
or the exception in `csxx_pending` until `release`.

| Event | [Runtime implementation](../runtime/tasks.c) | Effect |
| --- | --- | --- |
| `park`, `resume` | `detach_heap`, `restore_heap` | Suspend and restore the entire job-local heap between collections. |
| `finish` | `run_task`, [`collect_heap`](../runtime/csxx.c) | Clear the result on failure, root the reference result or exception, sweep and detach the survivors. Scalars and null contribute no managed root. |
| `publish` | `finish_job`, `publish_ready` | Make the detached job ready for adoption. An abandoned job is disposed instead. |
| `collect keep` | `mark_task`, `discard_task` | Keep or lose the caller's handle. A live unready job remains private. A ready retained task transfers the result graph and traces its cache without raising an exception. |
| `wait` | `csxx_task_wait`, `join_task` | Adopt a ready job or use the joined cache. An error is observed only at wait. Blocking time before readiness contributes no model step. |
| `release` | Caller drops its direct root | The next collection keeps only the remaining roots. |

`output_roots` proves that a pending exception suppresses even a non-null
return value. `always_shape` classifies every reachable state. `Steps.reaches`
specializes that invariant to arbitrary finite traces in `exclusive`,
`adopted_exact` and `wait_safe`. `Reachable.steps` and `Steps.snoc` extend
the trace by an actual wait in `hold_after_wait`. Repeating the wait preserves
the cache. Collection after the wait keeps the graph even if the task handle
has just become unreachable.

`rescan` uses the collector's idempotence and empty-root theorems. An
independently rooted result or exception can outlive the handle. After both
roots disappear, `release_last` proves the next collection removes the
payload. `root_only_loses_child` gives a concrete cyclic graph in which the
cache contains only node 0, the adopted list also contains node 1, and
unreachable node 2 is reclaimed.

## Native differential test

Run [the formal checker](README.md#run-the-checks) with `--compiler`.
[`TaskHeapOracle.lean`](TaskHeapOracle.lean) generates 7,680 distinct inputs
from 512 directed three-node graphs, three completion modes and five caller
paths. [`TaskHeapOracle.c`](TaskHeapOracle.c) runs the actual scheduler,
continuation ABI and collector. The worker allocates the graph and parks
on a timer. The owner waits for timer registration under the pool lock,
collects, then cancels the timer to wake the worker. Cancellation serves
as a deterministic synchronization point. No test relies on a chosen
sleep duration to win a scheduling race.

The worker returns a managed node, raises a different node while also
returning a non-null reference, or returns a scalar. The caller follows
one of five paths.

1. Drop the handle while parked, then let the worker finish.
2. Discard the published job without adoption.
3. Collect with a retained handle before waiting.
4. Wait explicitly twice, then retain only the direct result or exception.
5. Wait twice, remove the direct root and collect with only the cache.

Each row compares six successive snapshots. Each snapshot records child
and caller node masks, handle presence, cached and independently rooted
node masks, and the number of live jobs. The C harness also checks restored
heap bytes, list accounting, scalar values, repeated reference identity,
and final cleanup of jobs, cancellation states and managed objects.
The checker runs the complete input set under both normal and stressed
collection.

## Boundary of the result

The proofs assume a finite valid heap graph with correct roots, stable
edges and exclusive access at each transition. The model starts after
payload allocation. It omits intervening changes to edges, input copying,
shared-buffer ownership, nested jobs, groups, external transports and
unrelated caller objects. It assumes the runtime's release/acquire
publication and lock ordering implement these atomic transitions.
An outstanding wait is represented only when it can return. The model
makes no scheduler fairness or bounded-latency claim. The C tests exercise
real handoff and reclamation on finite inputs. They do not establish that
every possible native interleaving implements the transition system.
