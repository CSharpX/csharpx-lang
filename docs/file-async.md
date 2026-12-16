# Asynchronous file operations

The 0.17 preview implements whole-file text and binary operations in `System.IO.File`.
Each signature below also has an overload with a final
`System.Threading.CancellationToken` argument.

| Call | Task | Behavior |
| --- | --- | --- |
| `File.ReadAllBytesAsync(string path)` | `Task<byte[]>` | Reads raw bytes without decoding or removing a BOM. |
| `File.WriteAllBytesAsync(string path, byte[] bytes)` | `Task` | Takes a synchronous snapshot and creates or truncates the destination on a file worker. Null arrays are invalid. |
| `File.ReadAllTextAsync(string path)` | `Task<string>` | Reads UTF-8, strips one leading UTF-8 BOM and preserves embedded NULs and line breaks. |
| `File.WriteAllTextAsync(string path, string contents)` | `Task` | Creates or truncates the file and writes UTF-8 without adding a BOM or newline. |
| `File.AppendAllTextAsync(string path, string contents)` | `Task` | Opens the file for appending, creating it if needed. |
| `File.ReadAllLinesAsync(string path)` | `Task<string[]>` | Recognizes LF, CR and CRLF. An empty file gives an empty array. A final terminator adds no extra row. |
| `File.WriteAllLinesAsync(string path, string[] contents)` | `Task` | Overwrites the file with one host newline per element. |
| `File.AppendAllLinesAsync(string path, string[] contents)` | `Task` | Appends the supplied lines. The caller is responsible for any missing terminator on the preceding line. |

The caller snapshots the line array before returning the task. An element
set to `null` writes an empty line. A null array raises `ArgumentNullException`.
Line writes use CRLF on Windows and LF on Unix. Line reads preserve blank
lines and embedded NULs. Budget for the decoded text and the returned
array of individual strings during the operation. See [BatchReport](../examples/BatchReport/README.md)
for an example with bounded concurrency.

`null` text contents mean an empty string. Overloads for other encodings
and automatic directory creation are outside this preview. Use
[stream transfers](streams.md#asynchronous-transfers) to bound buffer memory.

```csharp
using System;
using System.IO;
using System.Threading;

var stop = new CancellationTokenSource();
try
{
    await File.WriteAllTextAsync("report.txt", "rows: 3\n", stop.Token);
    await File.AppendAllTextAsync("report.txt", "total: 42\n", stop.Token);
    string report = await File.ReadAllTextAsync("report.txt", stop.Token);
    Console.Write(report);
}
catch (OperationCanceledException error)
{
    Console.Error.WriteLine("Report canceled");
}
catch (IOException error)
{
    Console.Error.WriteLine(error.Message);
}
```

Await each dependent write before starting the next. Concurrent operations
on the same path can interleave, truncate one another or fail under host
file-sharing rules. A successful write closes the stream. It does not
guarantee durable storage after power loss.

## Scheduling and ownership

The calling thread validates arguments, reserves a [job slot](tasks.md#pool-capacity-and-shutdown)
and copies inputs onto the task's private heap. Copying a large payload takes
time on the caller. A separate native worker performs blocking file operations,
UTF-8 processing and cleanup. A pending `await` suspends a compute worker's
method, leaving that worker available for other work. A file task can finish
even while the only compute worker is blocked. A blocked file operation
occupies one file worker until the underlying system call returns.

The file pool grows on demand up to `CSXX_FILE_WORKERS`, a decimal integer
from 1 through 32, default 4. Configure it before starting the process.
This limit is independent of `CSXX_WORKERS`. Queued and active file operations
count toward `CSXX_MAX_JOBS`. Exhausting that budget or failing to start the
first file worker raises `InvalidOperationException` at submission. An
invalid worker limit is a fatal configuration error. For large files, bound
the number of simultaneous submissions to limit memory use. The whole
result and temporary read buffer can coexist.

A completed task retains its result or exception for repeated waits. Dropping
a handle does not cancel pending work. Normal shutdown drains outstanding
operations and joins the file workers. A blocked filesystem call can delay
shutdown. Keep the handles and await operations whose results matter.

## Errors and cancellation

- Null and empty paths raise `ArgumentNullException` and `ArgumentException`
  respectively at the call site. Supplying a null token raises
  `ArgumentNullException`. CSharpX represents the token as a reference.
- Most file errors are reported by the task. See [runtime faults](runtime-faults.md)
  for the mapping to `FileNotFoundException`, `UnauthorizedAccessException`
  and `IOException`. Invalid UTF-8 is an `IOException`. A NUL in a path
  produces `ArgumentException`.
- An already canceled token returns a completed task that raises
  `OperationCanceledException` on observation. It consumes no job slot and
  never opens the file. Cancellation removes queued requests under the
  scheduler lock. A compute worker then runs the cancellation path, which
  skips the requested I/O and releases the reservation before reporting
  the exception. This can finish while every file worker is busy. Wait
  for the task before relying on its completion or reusing capacity.
- Running operations check for cancellation between chunks and before
  returning a result. They cannot interrupt an in-progress open, read,
  write or close. A canceled write may have created or truncated a file or
  left partial output. Cancellation does not restore the previous contents.

Run `cargo test --locked --test file_async --test streams` from a source checkout to verify
progress, failure recovery, cancellation, worker limits and GC behavior.
