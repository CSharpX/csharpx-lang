# Bounded producer and consumer queues

The 0.17 preview of `System.Collections.Concurrent.BlockingCollection<T>`
supports immediate attempts to add or take a value. Give the constructor a
positive capacity to bound the number of pending items. A producer can use
the return value from `TryAdd` to defer work when the queue is full.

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

## Progress on the worker pool

The [BoundedQueue example](../examples/BoundedQueue/README.md) runs a
producer and a consumer concurrently. A failed attempt uses
`await Task.Delay(1)` to let other tasks run, including with a single
worker. This is polling, with timer and scheduling overhead. There is no
notification to resume exactly when an item or a slot becomes available.
Keep a retry limit or cancellation policy if another worker can fail.

Blocking `Add`, `Take`, `GetConsumingEnumerable` and overloads with a
timeout or cancellation token are unsupported. The compiler reports
`CSXX2008` for these calls. A synchronous wait or busy loop on a full
queue can occupy the only worker that could run the consumer. The preview
also omits custom backing collections and direct enumeration. Use
`ToArray()` to enumerate a snapshot.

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
