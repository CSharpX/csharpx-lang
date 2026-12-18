# ConcurrentQueue<T>

Use `System.Collections.Concurrent.ConcurrentQueue<T>` to share a FIFO queue
between native workers. The 0.17 preview supports `byte`, `bool`, `int`,
`long`, `float`, `double`, enums and strings, including null strings.
Array, task, struct and other class elements produce diagnostic `CSXX2027`.

```csharp
using System;
using System.Collections.Concurrent;
using System.Threading.Tasks;

var messages = new ConcurrentQueue<string>();
messages.Enqueue("queued");
await Task.Run(() => messages.Enqueue("complete"));
while (messages.TryDequeue(out var message))
    Console.WriteLine(message);
```

The example prints `queued` and `complete` in that order. The first
enqueue finishes before the second starts. Two independent producers
can acquire the queue lock in either order.
See [WorkQueue](../examples/WorkQueue/README.md) for four tasks processing
order lines and combining their results with `Task.WhenAll`.

## Operations

| Member | Behavior |
| --- | --- |
| `new ConcurrentQueue<T>()` | Creates an empty queue. |
| `Enqueue(T item)` | Adds one item at the tail. |
| `TryDequeue(out T result)` | Removes the head if present and returns true. |
| `TryPeek(out T result)` | Copies the head if present and returns true. The item stays in the queue. |
| `Count`, `IsEmpty` | Read-only observations at the time of each call. |
| `ToArray()` | Returns an independent FIFO snapshot. Use it with `foreach` or LINQ. |
| `Clear()` | Detaches all queued items. Callers may immediately enqueue more items. |

An empty read returns false and assigns the default value to the output.
Use the boolean result to distinguish an empty queue from a queued null,
zero or false. Use an existing variable or `out var item`. The preview
does not support `out _` or direct enumeration of the queue.

Each operation holds a lock specific to the queue. Another task can
modify it between calls, so use the result of `TryDequeue` directly.
An empty read makes no prediction about future producers. The queue does
not wait for arrivals or signal end-of-input. Await the producers before
draining a finite batch, or coordinate completion separately.

## Ownership and limits

Pass a queue to a static async method, capture it in a worker lambda or
return it from a task. A worker capture keeps the binding fixed while the
queue remains mutable. Workers can observe each other's operations. A
subsequent exception or cancellation leaves those operations in effect.

Every task heap owns a private collector header. The wrappers retain
reference-counted native storage and preserve queue identity, including
when a worker returns a captured queue. A final release reclaims any
remaining items. Scalar bits are stored directly. String contents are
copied into native storage at enqueue and into the reader's heap on a
successful read. Embedded NULs and UTF-16 lengths are preserved.

Queue storage grows in blocks of 64 items. Each block is circular. A
single-block queue can reuse the front slots as readers remove entries,
even under a steady load that never drains the queue. A drained queue may keep
one empty block until `Clear` or final release. Queued storage is outside
the managed heap figures reported by `CSXX_GC_STATS`. Budget for it
separately and limit outstanding input in the application. For a capacity limit use the
[bounded collection](bounded-queue.md). Exhausting native memory or the
signed 32-bit count limit is fatal. Snapshots hold the lock for the
entire copy and need space for a second copy of the data.

Run `cargo test --locked --test concurrent_queue` to check FIFO order,
scalar widths, overlapping operations, worker ownership and GC stress.
