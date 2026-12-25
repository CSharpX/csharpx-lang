# Binary files, streams and disposal

Use `System.IO.File` with a [byte array](byte.md) for small inputs. A
`byte[]` stores all values from 0 through 255, including embedded zeros.

```csharp
using System;
using System.IO;

byte[] bytes = [0, 255, 128];
await File.WriteAllBytesAsync("data.bin", bytes);
var result = await File.ReadAllBytesAsync("data.bin");
Console.WriteLine(result[1]);
```

This prints `255`. The binary methods preserve every byte, including any BOM.
`ReadAllBytes(path)` and `WriteAllBytes(path, bytes)` block the calling thread.
Both asynchronous methods accept an optional final `CancellationToken` and
use the [file worker pool](file-async.md). They operate on whole files.
A write creates or truncates its destination. A null buffer is rejected before
opening it. Async writes take a private copy during submission.

For ordinary nonempty files the reader allocates the final array using the
reported size. It reads that many bytes and reports a premature end as
`IOException`. Growth after the size check is outside the read. Zero-sized
and non-regular inputs use a growing buffer until EOF. Arrays have a signed
32-bit length limit. Use a stream to process larger files.

## Bounded buffers

```csharp
using System;
using System.IO;

using var input = File.OpenRead("data.bin");
using var output = File.Create("copy.bin");
input.CopyTo(output, 65536);
Console.WriteLine(output.Length);
```

Run this after the preceding example. It prints `3`. The [FileHash CLI](../examples/FileHash/README.md)
also uses a single buffer and handles partial reads by processing just the returned count.

| Factory | Access | Starting state |
| --- | --- | --- |
| `File.OpenRead(path)` | Read | Requires an existing file |
| `File.Create(path)` | Read and write | Creates or truncates the file |
| `File.OpenWrite(path)` | Write | Creates if missing, preserves an existing tail |
| `new MemoryStream()` or `new MemoryStream(capacity)` | Read and write | Empty, expandable |
| `new MemoryStream(bytes)` | Read and write | Wraps the caller's array, fixed capacity |

`File.Open(path, mode)` returns a read/write file stream except in append mode. The supported
`System.IO.FileMode` values select the following behavior.

| Mode | Behavior |
| --- | --- |
| `CreateNew` | Create exclusively. An existing file raises `IOException`. |
| `Create` | Create or truncate, like `File.Create`. |
| `Open` | Open an existing file without truncation. |
| `OpenOrCreate` | Preserve an existing file or create an empty file. |
| `Truncate` | Require an existing file and truncate it. |
| `Append` | Write-only, creating a missing file. Starts at the initial end and rejects writes before it. This does not serialize multiple writers. |

`CreateNew` uses a single exclusive open. It prevents a second creator from
overwriting the winner. The new file can be visible while content is still
being written. The caller must handle partial output after a failure.

Both `FileStream` and `MemoryStream` implement `Stream`. The initial position
is zero except in append mode. File streams require seekable files. Use the factory methods above
to open them.

- `Read(buffer, offset, count)` returns the number of bytes actually read.
  A positive request at EOF returns zero. A read may be shorter than requested.
  `ReadByte()` returns an `int` between 0 and 255 or -1 at EOF.
- `Write(buffer, offset, count)` and `WriteByte(value)` advance the position.
- `CopyTo(destination)` uses an 81,920-byte buffer. A second argument sets the
  buffer size. Use distinct streams and files for the source and destination.
- `MemoryStream.ToArray()` returns a fresh array of the entire logical content,
  including after disposal. Changing that copy leaves the stream unchanged.
- `CanRead`, `CanWrite` and `CanSeek` are false after `Close()` or `Dispose()`.
  Closing twice is safe. Reads, writes and flushes on closed streams throw
  `ObjectDisposedException`. Opening, seeking, reading, flushing and closing
  can also raise typed [I/O faults](runtime-faults.md).

## Flushing a file

On a `FileStream`, `Flush()` and `Flush(false)` drain the C output buffer
to the operating system. Neither requests a disk sync. To request one after
the copy above, call `output.Flush(true)` after `input.CopyTo(output, 65536)`.
For a writable file this first drains the buffer, then calls `fsync` on
POSIX systems or `_commit` on Windows. A read-only file skips the disk
request. A flush or sync failure raises `IOException`.

Only `FileStream` exposes `Flush(bool flushToDisk)`. A variable declared as
`Stream` or `MemoryStream` offers only `Flush()` for synchronous flushing.
Await any pending operation on the stream before calling `Flush`. An
overlapping flush raises `InvalidOperationException`. Synchronous flushing
blocks the current thread. `FlushAsync()` still drains the buffer without
requesting a disk sync.

A successful file sync does not sync the parent directory or guarantee
that a new directory entry survives a crash. It cannot protect against
loss of the storage device.

## Asynchronous transfers

```csharp
using System;
using System.IO;
using System.Threading;

var stop = new CancellationTokenSource();
await using var input = File.OpenRead("data.bin");
await using var output = File.Open("new-copy.bin", FileMode.CreateNew);
await input.CopyToAsync(output, 65536, stop.Token);
await output.FlushAsync(stop.Token);
Console.WriteLine(output.Length);
```

Run this after creating `data.bin` above, choosing a fresh output name.
[AsyncCopy](../examples/AsyncCopy/README.md) demonstrates the explicit loop
for applications that need to inspect each chunk.

| Operation | Result |
| --- | --- |
| `ReadAsync(Memory<byte> buffer)` | `Task<int>` for a checked writable range, including a short final read. |
| `WriteAsync(ReadOnlyMemory<byte> buffer)` | `Task` writing the visible range. See [memory-backed transfers](stream-memory.md). |
| `ReadAsync(byte[] buffer, int offset, int count)` | `Task<int>` with the actual count. Zero for EOF or a zero-length request. |
| `WriteAsync(byte[] buffer, int offset, int count)` | `Task` that completes after the requested slice has been written to the stream. |
| `CopyToAsync(Stream destination)` | `Task` for the remaining bytes, starting at the current positions. An optional second argument sets the maximum block size. |
| `FlushAsync()` | `Task` that drains buffered writes to the operating system. |
| `DisposeAsync()` | `Task` that closes the stream. See [asynchronous disposal](async-disposal.md). |

All transfer and flush signatures accept an optional final `CancellationToken`.
An explicit null token is invalid. Await each task before using the same
stream or buffer again. The file worker retains the buffer, so a write
observes its contents during transfer. Whole-file `File.WriteAllBytesAsync`
takes a snapshot instead. Nullable reference checks and argument validation
run on the caller. A pre-canceled request returns a completed canceled task
without using a job slot. A queued cancellation can release the reservation
without waiting for a busy file worker. An in-flight cancellation is cooperative between
chunks and can leave a prefix transferred. It cannot interrupt a system call.
Check the stream positions after cancellation. An I/O error can leave the
underlying file partially written.

- A file operation runs on the [file pool](file-async.md#scheduling-and-ownership).
  A pending `await` releases its compute worker. Opening a file still blocks
  the caller. The implementation uses blocking stdio on dedicated threads.
- A copy involving a file reserves both streams for a single job. A file-to-file
  copy uses at most 16 KiB of native scratch space, even for a larger requested
  buffer. A memory destination must hold the full result. Its capacity is
  reserved on the caller using the source's cached length before submission.
  Use stable, distinct files. A stream cannot copy to itself asynchronously.
- Memory-only transfers run inline. The task is ready on return. Validation,
  resizing and synchronous memory stream exceptions can happen at the call.
- While a file transfer is pending, an overlapping operation, close, or access
  to `Length` or `Position` raises `InvalidOperationException`. Independent
  streams can be active together. Dropping a task does not cancel the job.
  Always await it before leaving a disposal scope.
- A byte-array argument can use `[0, 255]` or `[]`. The
  [generic inference rules](generic-inference.md) use individual element
  conversions when choosing between array overloads. Use an explicit
  `new byte[] { 0, 255 }` to select a byte array in an ambiguous call.

### Subset differences

CSharpX does not include `Seek`, `SetLength`, file-sharing configuration,
synchronous span overloads, non-byte memory, `ValueTask` or arbitrary encoding support.
`Length` is cached at open and updated after writes through this stream.
`Position` is an auto-property. Assigning it requests a position for the next
transfer, which performs range checks and seeks if needed. Both properties
remain readable after close. Do not rely on observing external file changes
through them. File sharing follows host stdio behavior.

Keep each stream on its owning heap. A task can return a stream to its caller
after finishing. Capturing a live stream for simultaneous use in `Task.Run`
is rejected. Shared byte buffers use atomic element accesses. Multi-byte
transfers do not provide an atomic snapshot of concurrent modifications.

## Using resources

A synchronous `using` declaration disposes a reference or value `struct` implementing
`System.IDisposable` (such as `FileStream`, `MemoryStream`, `NativeBuffer<T>`, `NativeArena`, or user-defined `[MustDispose]` structs) at the end of its enclosing block without boxing. A parenthesized
statement limits the lifetime to its body. An expression resource is
evaluated once. Declarations require an initializer and the resource binding
is read-only. Null reference resources are skipped.

```csharp
using System;
using System.IO;

using (var stream = new MemoryStream())
{
    stream.WriteByte(42);
    stream.Position = 0;
    Console.WriteLine(stream.ReadByte());
}
```

The compiler lowers disposal to nested `try` and `finally` blocks. Each
initializer runs before its own cleanup region. Completed initializations
are cleaned up in reverse order on normal exit, exceptions, `return`, `break`
and `continue`. A pending `await` retains live resources. Explicit disposal
reports close errors. The collector releases unreachable file handles as a
fallback without propagating those errors. Use a separate declaration per
resource. For asynchronous cleanup use [`await using`](async-disposal.md).
Pattern-only disposal without `IDisposable` remains outside the current subset (except `ref struct` types declaring a `Dispose()` method).
