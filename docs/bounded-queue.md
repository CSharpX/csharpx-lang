# Bounded producer and consumer queues

In 0.30, `System.Collections.Concurrent.BlockingCollection<T>` supports
synchronous waits, integer millisecond timeouts and cancellation.
Give the constructor a positive capacity to bound the number of pending
items. Use the single-argument `TryAdd` or `TryTake` for an immediate result.

```csharp
using System;
using System.Collections.Concurrent;

using var messages = new BlockingCollection<string>(1);
Console.WriteLine(messages.TryAdd("first"));  // True
Console.WriteLine(messages.TryAdd("second")); // False
messages.CompleteAdding();
Console.WriteLine(messages.IsCompleted);      // False
if (messages.TryTake(out var message)) Console.WriteLine(message);
Console.WriteLine(messages.IsCompleted);      // True
```

## Capacity and completion

| Member | Behavior |
| --- | --- |
| `new BlockingCollection<T>(int boundedCapacity)` | A capacity below 1 throws `ArgumentOutOfRangeException`. Storage grows as needed. |
| `new BlockingCollection<T>()` | Creates an unbounded FIFO with `BoundedCapacity` equal to -1. |
| `Count`, `BoundedCapacity` | Return the current number of items and the configured limit, respectively. |
| `TryAdd(T item)` | Returns true on insertion or false if full. After completion of adding it throws `InvalidOperationException`, even if the queue is full. |
| `TryTake(out T item)` | Removes the oldest item. An empty read returns false and writes the default value, including when adding has completed. |
| `Add(T item)`, `Add(T item, CancellationToken token)` | Waits for space. Throws `InvalidOperationException` if adding has completed. |
| `Take()`, `Take(CancellationToken token)` | Waits for the oldest item. Throws `InvalidOperationException` once a completed queue is empty. |
| `TryAdd(T item, int millisecondsTimeout)` | Waits for space up to the timeout, returning false if still full. Also accepts a trailing `CancellationToken`. |
| `TryTake(out T item, int millisecondsTimeout)` | Waits for data up to the timeout. A timeout or an empty completed queue returns false and writes the default value. Also accepts a trailing `CancellationToken`. |
| `CompleteAdding()` | Closes admission permanently. Existing items remain available. Repeated calls are safe. |
| `IsAddingCompleted` | True after `CompleteAdding()`. |
| `IsCompleted` | True when adding has completed and all items have been taken. |
| `ToArray()` | Copies queued items in FIFO order without removing them. |
| `Dispose()` | Releases outstanding items. Further operations on any alias throw `ObjectDisposedException`. Repeated disposal is safe. |

Each operation takes a lock on the collection. A snapshot holds the lock
for the entire copy. A successful
add publishes exactly one item before a competing `CompleteAdding` closes
admission. A later add throws. With multiple producers, let a coordinator
complete adding after all producers finish. Checking `Count` or
`IsAddingCompleted` separately cannot reserve a slot. An empty queue can
receive more work until adding has completed.

## Timeouts and cancellation

Zero tries immediately, `-1` waits indefinitely and a value below `-1`
throws `ArgumentOutOfRangeException`. The wait checks a monotonic deadline
after each wakeup. Scheduling and lock contention can delay the return.
Cancellation raises `OperationCanceledException`, including when the token
was canceled before the call. A canceled `TryTake` writes the default
value to its destination. Invalid timeouts and disposal leave that
destination unchanged. Cancellation cannot undo a completed transfer.

This example waits for the producer to close admission, then exits the
loop after draining the final item.

```csharp
using System;
using System.Collections.Concurrent;
using System.Threading;
using System.Threading.Tasks;

using var messages = new BlockingCollection<int>(1);
var stop = new CancellationTokenSource();
var token = stop.Token;
var producer = Task.Run(() => {
    try
    {
        messages.Add(42, token);
        messages.Add(43, token);
    }
    finally { messages.CompleteAdding(); }
});
while (messages.TryTake(out var item, -1, token))
    Console.WriteLine(item);
await producer;
```

An abandoned consumer can leave a producer waiting for space. Arrange
for a supervisor to cancel both sides on failure. A wait without a
timeout or cancellation can last indefinitely.

## Progress on the worker pool

The [BoundedQueue example](../examples/BoundedQueue/README.md) runs a
producer and a consumer concurrently. A failed attempt uses
`await Task.Delay(1)` to let other tasks run, including with a single
worker. This is polling, with timer and scheduling overhead.

Blocking calls sleep on native conditions. A transfer, completion,
disposal or cancellation wakes affected waiters. A waiter rechecks the
queue under its lock. There is no fairness guarantee between waiters.
The calling worker keeps its own stack and heap until the call returns.
When the last unblocked worker needs to wait, the scheduler can start a
replacement to run the other side, even with `CSXX_WORKERS=1`. The pool
retains these threads until exit. It permits up to eight above the
configured worker count and at most 128 in total. Returning workers can
briefly overlap replacements. Normal dispatch observes the configured
limit again as running jobs finish.

If the scheduler cannot provide a replacement when required, the wait
throws `InvalidOperationException`. Normal shutdown also interrupts
pending collection waits on detached tasks with this exception. For high
fan-out or asynchronous pipelines, use [channels](channels.md). A cyclic
dependency or an unrelated worker blocked in native code can still
prevent progress.

The preview omits `TimeSpan` overloads, `GetConsumingEnumerable`, custom
backing collections and direct enumeration. Use `ToArray()` to enumerate
a snapshot.

## Storage and ownership

The collection uses the same native storage and element restrictions as
[`ConcurrentQueue<T>`](concurrent-queue.md). Elements can be `byte`,
`bool`, `int`, `long`, `float`, `double`, enums or strings, including
null strings. Other element types produce `CSXX2027`. Capacity limits item
count. A large string or a snapshot can still consume substantial memory.
Queued native storage is outside `CSXX_GC_STATS` heap totals.

Pass the collection directly to a static async method or capture it in
`Task.Run`. All workers see the same capacity, items, completion and
disposal state. Wait for them to finish before the enclosing `using`
scope ends. A worker that needs to share the collection must receive its
concrete type. Local conversions to `IDisposable` preserve identity.

Run `cargo test --locked --test concurrent_queue` for capacity races,
completion and disposal checks, cooperative retries, and diagnostic tests.
