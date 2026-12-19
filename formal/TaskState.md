# One suspended worker and one wakeup

[`TaskState.lean`](TaskState.lean) starts just after a worker has
yielded from a successful `csxx_park` call. The frame is private and
the scheduler has yet to register the wait. A producer can finish in
this gap. A cancellation can arrive before a timer is linked.

## Events in the model

The events below model operations from [`runtime/tasks.c`](../runtime/tasks.c).
The state records the worker's phase, the source signal, whether a timer
expired, the enqueue and callback counts, and the cancellation bit read
by the callback.

| Code | Event | Modeled operation |
| --- | --- | --- |
| `p` | Register | `park_job` rechecks the dependency. For a positive delay, `add_timer` rechecks cancellation. A signaled source queues the worker immediately. Otherwise the scheduler records the dependency waiter or links a timer. |
| `s` | Signal | `publish_ready` completes the dependency once. For a delay, `csxx_cancel` may run repeatedly. Each can enqueue a registered waiter. |
| `t` | Poll a due timer | `wake_timer` unlinks a pending delay before queuing it. A missing timer has no effect. |
| `d` | Attempt dispatch | A queued worker runs its callback once. For a delay the callback samples the token. An empty poll leaves the state unchanged. |

## Proven properties

The scheduler uses Rattle's [labelled transition system](third_party/rattle/X86/Base/Lts.lean).
`replay_iff` proves that the executable interpreter and the step relation
accept exactly the same schedules. `reachable_iff` uses upstream
[`Steps.reaches` and `Reachable.steps`](third_party/rattle/X86/Proofs/Reachable.lean)
to connect successful replay to arbitrary reachable states.

The invariant counts every enqueue as either one pending resume or one
completed callback. It bounds both counts by one over arbitrary finite
histories. Once registration and notification have both happened, a
worker is queued or already resumed. A later notification cannot change
the callback's observation. Repeated cancellation is idempotent.

* `sp` and `ps` reach the same runnable state. With the registration
  recheck removed, `lost_without_recheck` constructs a completed dependency
  with a stranded worker and proves that every legal continuation keeps
  it stranded.
* For a delay, `ptsd` and `ptds` both resume once. Only the former sees
  cancellation in the callback. Expiry decides who queues the worker.
  The later token read decides what that worker observes.

## Native replay and assumptions

Run the [formal checker](README.md#run-the-checks) to compare every
permitted schedule of zero through six events against
[`TaskStateOracle.c`](TaskStateOracle.c). The 119 dependency schedules
and 3,098 timer schedules exercise the runtime functions above. Each row
compares eight observations before cleanup. A dependency's stored waiter
pointer becomes dormant after publication, so only a pending subscription
counts as waiting. Partial schedules are completed after recording the row to
check that the queue, frame and timer can be released.

The model assumes one owner, one successful suspension, one dependency
publication, a live task or token and serialization of scheduler updates
under `pool_lock`. The callback completes immediately. A signal racing
its token read is ordered before or after that observation. Native replay
uses a single deterministic driver and injected deadline polls. On
Windows it selects the runtime's timer fallback to avoid a background
waiter. These checks leave scheduler fairness, real-time deadlines, the
lock implementation, multiple simultaneous waiters, generated coroutine
code and heap ownership outside this result. [TaskHeap](TaskHeap.md)
addresses ownership separately.
