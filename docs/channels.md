# Asynchronous channels

`System.Threading.Channels` transfers values between
workers. A suspended operation registers a native waiter. The scheduler
resumes it when a peer, completion or cancellation makes progress possible.
A single compute worker can run both sides of a bounded pipeline.

```csharp
using System;
using System.Threading.Channels;
using System.Threading.Tasks;

Channel<string> inbox = Channel.CreateBounded<string>(2);
var producer = Task.Run(async () => {
    try
    {
        await inbox.Writer.WriteAsync("open");
        await inbox.Writer.WriteAsync("process");
        await inbox.Writer.WriteAsync("close");
    }
    finally { inbox.Writer.TryComplete(); }
});

while (await inbox.Reader.WaitToReadAsync())
{
    while (inbox.Reader.TryRead(out var item)) Console.WriteLine(item);
}
await producer;
```

This prints `open`, `process` and `close` on separate lines. The final
`await` observes producer exceptions. If the consumer can fail, pass a
`CancellationToken` to writes so that the consumer can unblock the producer
before awaiting it. The [Channels example](../examples/Channels/README.md)
shows this pattern.

## Capacity and ownership

| Factory | Delivery |
| --- | --- |
| `Channel.CreateBounded<T>(capacity)` with positive capacity | Up to `capacity` items wait in FIFO order. A full channel suspends asynchronous writers. |
| `Channel.CreateBounded<T>(0)` | A write waits for a reader. A waiting writer's item can be peeked. `Count` stays zero. |
| `Channel.CreateUnbounded<T>()` | No configured capacity. Writes can grow the native queue until memory or the signed 32-bit count limit is exhausted. |

Negative capacities throw `ArgumentOutOfRangeException`. The factory
requires an explicit element type. Each channel has read-only `Reader` and
`Writer` properties. Pass a `Channel<T>`, `ChannelReader<T>` or
`ChannelWriter<T>` to a static async method or capture it in `Task.Run`.
Workers share the same channel. Each heap traces its own endpoint wrappers.

Elements can be scalar primitives (`bool`, `char`, `sbyte`, `byte`, `short`, `ushort`, `int`, `uint`, `long`, `ulong`, `float`, `double`, `decimal`, `IntPtr`, `UIntPtr`), enums, nullable `T?`, strings (including null strings), `Option<T>` / `Result<T, TError>` over sendable types, `ImmutableArray<T>`, `NativeBuffer<T>` and `NativeArena` handles transferred via `.Move()`, immutable `readonly struct` values, and deep-immutable `record` graphs. Unsupported mutable heap payloads produce
`CSXX2027`. Passing an arbitrary mutable class graph or mutable array between workers through
a channel is unsupported.

## Operations

| Member | Behavior |
| --- | --- |
| `Reader.Count` | Current buffered item count. `CanCount` is true. `CanPeek` is false for native owners. |
| `Reader.TryPeek(out T item)` | Observes the next value without removing it. |
| `Reader.TryRead(out T item)` | Takes one value immediately. Both try methods write the default value and return false when empty. |
| `Reader.ReadAsync()` | Returns a `Task<T>`. Waits for and consumes one value. |
| `Reader.WaitToReadAsync()` | Returns a `Task<bool>`. False means the writer completed and all values were drained. |
| `Writer.TryWrite(T item)` | Returns false when full, closed or missing a partner for a zero-capacity channel. |
| `Writer.WriteAsync(T item)` | Returns a `Task`. Waits for delivery to a reader or admission to the buffer. |
| `Writer.WaitToWriteAsync()` | Returns a `Task<bool>`. False means no further writes will be accepted. |
| `Writer.TryComplete()` | Closes admission once. Returns false if already closed. |
| `Writer.Complete()` | Closes admission. Repeated completion throws `InvalidOperationException`. |
| `Reader.Completion` | A `Task` that completes when admission is closed and all buffered values have been consumed. Each local reader caches its own task. |

A successful readiness wait is a hint. A competing worker may act first.
Retry `TryRead` or `TryWrite` in a loop, or use `ReadAsync` and `WriteAsync`
to obtain a specific transfer. Use a coordinator to complete the writer
once all producers finish. After completion, queued writers fail and the
reader can drain accepted values. Reading past the end or writing after
completion faults the returned task with `ChannelClosedException`.

All four asynchronous read, write and readiness methods accept an optional
final `CancellationToken`. Passing an explicit null token throws
`ArgumentNullException` at the call. A pre-canceled request consumes no
item or slot. A suspended request races cancellation under the same lock
as delivery. When cancellation wins, awaiting the task throws
`OperationCanceledException`, and the channel can still be used.

## Resource limits and shutdown

A ready operation returns an already completed task. A suspended transfer
uses a native promise and no additional worker or `CSXX_MAX_JOBS` slot.
The scheduler lock protects waiter lists and queue changes. Parked readers
and writers are served in FIFO order within each direction. Task execution
after wakeup can occur in a different order.

Removing a buffered string or accepting one from a parked writer transfers
its native copy under that lock. The reader releases the lock before
allocating the managed string and freeing the transferred copy. A peek
borrows the bytes, so it must finish copying while the lock is held.
Delivery to an already parked reader uses the promise's detached heap.

Capacity limits buffered items only. Each suspended write retains a copy of
its payload. Limit producer concurrency as well as channel capacity. A new
operation that would have to wait when the channel already has 65,536
pending promises throws `InvalidOperationException`. Accessing `Completion`
and matching an existing waiter remain possible at that limit.

Dropping a read or write task leaves its transfer active. In particular,
a losing `Task.WhenAny` read can still consume the next item. Cancel and
observe losing operations when they should stop. Collection can remove
unobserved readiness waits safely. Once all endpoint wrappers disappear,
the runtime settles outstanding waits. On process exit it also releases
suspended channel operations in detached jobs. Await all producers and
consumers explicitly before exit for predictable delivery.

The preview uses `Task` and `Task<T>` for asynchronous operations. It omits
`ValueTask`, options objects, drop policies, error arguments to completion,
`ReadAllAsync` and asynchronous enumeration. The
[BlockingCollection preview](bounded-queue.md) remains available for code
that only needs immediate attempts.

## Reproducing the comparison

From the source checkout, run the following commands.

```sh
cargo test --locked --test channels
cargo build --locked --release
python3 benchmarks/channels.py --workers 1
python3 benchmarks/channels.py --workers 4
```

[The benchmark](../benchmarks/channels.py) uses one producer and one
consumer, a capacity of 64 and 4,096 integers. It checks FIFO order and
the final sum for three strategies. The first retries
`BlockingCollection<T>` operations with `Task.Delay(1)`. The second awaits
each channel transfer. The third waits for channel readiness only after a
failed immediate attempt. Each Release binary runs once to warm up, then
six measured rounds in rotating order. Timing includes startup and exit.
The results measure these waiting policies at a chosen capacity. They
depend on timer granularity and contention. Use `--output results.json`
to save raw timings.


## Native ownership

Starting with the 0.39 beta, a write of a direct `NativeBuffer<T>` or
`NativeArena` element consumes the submitted generation on entry. The queue
or channel owns it until delivery. A rejected write, cancellation before
delivery, discarded queue or unclaimed channel read releases that generation.
A canceled read that loses the race to delivery must still be awaited.
Use a valid receiver and token. Exceptions while evaluating arguments occur
before admission.

```csharp
using System.Buffers;
using System.Threading.Channels;
var channel = Channel.CreateBounded<NativeBuffer<int>>(1);
using var source = NativeBuffer<int>.Allocate(4);
source[0] = 42;
await channel.Writer.WriteAsync(source.Move());
using var received = await channel.Reader.ReadAsync();
System.Console.WriteLine(received[0]);
channel.Writer.Complete();
```

Wait for capacity before moving if you need to retry. A false
`TryWrite` still consumes its native argument. After a successful read
use `using` or a `finally` block. Take a native task result once. A second
attempt throws `ObjectDisposedException` and leaves the first owner intact.
Checking readiness does not consume a result. Peeking, taking
a queue snapshot and gathering these handles with a typed `Task.WhenAll`
would duplicate ownership and are rejected. Do not wrap owners inside a
shared immutable graph. See the [failure and cancellation tests](../tests/native/ownership.csxx).
