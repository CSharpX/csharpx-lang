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

Both `FileStream` and `MemoryStream` implement `Stream`. The initial position
is zero. File streams require seekable files. Use the factory methods above
to open them.

- `Read(buffer, offset, count)` returns the number of bytes actually read.
  A positive request at EOF returns zero. A read may be shorter than requested.
  `ReadByte()` returns an `int` between 0 and 255 or -1 at EOF.
- `Write(buffer, offset, count)` and `WriteByte(value)` advance the position.
  `Flush()` drains the C output buffer. It provides no crash-durability guarantee.
- `CopyTo(destination)` uses an 81,920-byte buffer. A second argument sets the
  buffer size. Use distinct streams and files for the source and destination.
- `MemoryStream.ToArray()` returns a fresh array of the entire logical content,
  including after disposal. Changing that copy leaves the stream unchanged.
- `CanRead`, `CanWrite` and `CanSeek` are false after `Close()` or `Dispose()`.
  Closing twice is safe. Reads, writes and flushes on closed streams throw
  `ObjectDisposedException`. Opening, seeking, reading, flushing and closing
  can also raise typed [I/O faults](runtime-faults.md).

### Preview differences

Stream methods run synchronously. A worker performing a stream operation
is occupied until that operation returns. Whole-file async calls are available
separately. There is no `Stream.ReadAsync`, `WriteAsync`, `CopyToAsync`, `Seek`,
`SetLength`, file-sharing configuration, `Span<T>` or arbitrary encoding support.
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

A synchronous `using` declaration disposes one reference implementing
`System.IDisposable` at the end of its enclosing block. A parenthesized
statement limits the lifetime to its body. An expression resource is
evaluated once. Declarations require an initializer and the resource binding
is read-only. Null resources are skipped.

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
resource. `await using`, disposable value types and pattern-only disposal
are outside this preview.
