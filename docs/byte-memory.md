# Byte memory and pools in CSharpX 0.22

Use `Memory<byte>` to keep a range of an array in a field, return it from a
helper or hold it across an `await`. Use `ReadOnlyMemory<byte>` to expose
only reads through that range. Other aliases can still change the bytes.
Both are value types containing a traced array reference, offset and count.
Copying or slicing the descriptor keeps the entire backing array alive.
It does not copy the payload or store an interior pointer.

```csharp
using System;
using System.Buffers;

byte[] input = [10, 20, 30, 40];
using IMemoryOwner<byte> owner = MemoryPool<byte>.Shared.Rent(2);
Memory<byte> window = owner.Memory.Slice(0, 2);
input.AsMemory(1, 2).CopyTo(window);
ReadOnlyMemory<byte> result = window;
Console.WriteLine(result.Span[1]); // 30
```

For a complete application, run `csxx run examples/LeasedCopy --release`.
See [memory-backed stream transfers](stream-memory.md) for cancellation,
short reads and the [copy benchmark](../benchmarks/io_copy.py).

## Ranges

Import `System`. The two types share the following operations.

| Expression | Behavior |
| --- | --- |
| `new Memory<byte>(array)` or `new Memory<byte>(array, start, length)` | Wrap all or part of a byte array. The read-only constructor takes the same arguments. |
| `array.AsMemory()`, `array.AsMemory(start)`, `array.AsMemory(start, length)` | Get a writable range. A byte array also converts implicitly to either memory type. Writable memory converts to read-only memory. |
| `default`, `Memory<byte>.Empty`, `ReadOnlyMemory<byte>.Empty` | Empty descriptors. A null byte array gives an empty range. |
| `Length`, `IsEmpty`, `Slice(start)`, `Slice(start, length)` | Use offsets relative to this range. The end is valid for an empty slice. An invalid range throws `ArgumentOutOfRangeException`. |
| `Span` | Borrow a [byte view](byte-views.md) with matching write permission. Index the view to access bytes. |
| `ToArray()` | Copy the visible bytes into a new array. |
| `CopyTo(destination)`, `TryCopyTo(destination)` | Copy into writable memory with overlap safety in either direction. A short destination stays unchanged. The first call throws `ArgumentException` and the second returns `false`. |

An exact overload wins. For a `byte[]` argument, C# 14 span conversions
take priority over conversion to memory. An inferred array containing both
writable and read-only memory uses the read-only element type.

Bounds checks validate the starting offset before subtracting it from the
available length. Slices never rely on an unchecked sum of two user inputs.

Keep memory in an async local. Pass it to a synchronous helper to obtain a
fresh `Span` after an await. This preview restricts spans in the async body
to the region before suspension. A span or `stackalloc` buffer cannot be
converted into lasting memory. Use `ToArray()` for an independent copy.
Async method parameters and `Task.Run` captures of these memory structs
remain restricted. Only `byte` is supported. The preview has no pinning,
custom memory managers or raw native allocator behind these types.

## Renting and returning storage

Import `System.Buffers`. Initialize every byte you intend to read. A rental
may be larger than requested and may contain data from a previous user.
Slice to the requested size and pass only initialized bytes to a writer.

- `MemoryPool<byte>.Shared.Rent(size)` returns an `IMemoryOwner<byte>`.
  Omitting the size or using `-1` requests 4096 bytes. Smaller values throw
  `ArgumentOutOfRangeException`. The preview supplies a sealed disposable
  owner. User implementations of this interface are outside the subset.
  Use `using` to dispose it on success, fault or cancellation. Repeated
  disposal is safe. Disposal requests clearing at final release.
- `ArrayPool<byte>.Shared.Rent(minimumLength)` returns a byte array. A
  negative length throws `ArgumentOutOfRangeException`. Call
  `Return(array)` or `Return(array, true)` in a `finally` block. The second
  form requests clearing. A null, foreign or already returned array raises
  `ArgumentNullException`, `ArgumentException` or `ObjectDisposedException`,
  respectively. Return each rental once.
- Positive requests through 1 MiB round up to a power of two, at least
  16 bytes. Zero and larger requests use their exact size and bypass
  caching. Both pools share a cache with up to eight blocks per bucket
  and a 4 MiB total limit including allocation headers. GC stress disables
  the cache. Dropping a rental without returning it leaves cleanup to GC.

### Closing a rental

After return or disposal, stop using **all** aliases. A retained descriptor
can still report its length or describe a subrange. New borrows, element
access through the returned array and new stream transfers are rejected.
This also applies to a `MemoryStream` opened over the array before return.
You can still close the stream.
A span already obtained or a transfer already admitted can still hold the
storage. Return neither revokes an existing lease nor synchronously erases
its bytes. The runtime waits for unreachable managed aliases to be collected
and for the last worker reference to leave before clearing or reusing a
block. Do not use the pool as a secure erasure mechanism.

An I/O cancellation request does not release storage. Wait for the task to
finish before touching the transferred range. Avoid concurrent use of the
same bytes through another alias. The pool protects its own bookkeeping.
Applications still need to coordinate access to shared data.

## Observing reuse and scheduling

Set [`CSXX_GC_PROFILE`](gc-profile.md) to a new file path. The final record
contains `byte_pool` counters. A return need not result in a cache hit.
File job heap records include an `io` object with the operation `kind`,
`canceled_in_queue` and monotonic timestamps in nanoseconds.

| Field | Event |
| --- | --- |
| `submitted_ns` | The scheduler admits the request. |
| `started_ns` | A worker begins executing the job, including cleanup for a canceled queue entry. |
| `completed_ns` | Underlying access and reservation release finish, before final heap processing. |
| `resumed_ns` | A suspended direct await resumes. This is null when no such resumption was recorded, including blocking waits and already completed tasks. |

Subtract timestamps within a job to measure queueing, work and resumption
separately. Queued cancellation can skip all file access. Synchronous calls
and inline completions do not create file job records. Profiled runs include
instrumentation costs. See [file tasks](file-async.md) for scheduling limits.
