# Memory-backed stream transfers in CSharpX 0.22

Use a `Memory<byte>` when a byte range needs to outlive a call or stay in
an async method across a suspension. Borrow its `Span` only for synchronous
work. A range over an array holds the array alive, including the bytes
outside the range. A range over rented storage additionally depends on its
owner for permission to start new operations.

## Copy exactly the bytes read

```csharp
using System;
using System.Buffers;
using System.IO;

using IMemoryOwner<byte> owner = MemoryPool<byte>.Shared.Rent(65536);
Memory<byte> block = owner.Memory.Slice(0, 65536);
await using var input = File.OpenRead("input.bin");
await using var output = File.Open("copy.bin", FileMode.CreateNew);

int count = await input.ReadAsync(block);
while (count > 0)
{
    ReadOnlyMemory<byte> payload = block.Slice(0, count);
    await output.WriteAsync(payload);
    count = await input.ReadAsync(block);
}
await output.FlushAsync();
```

Choose a fresh destination. Await the write before refilling the block.
Read the returned count even if the request was for a full block. A short
read can occur before EOF, and unwritten bytes in a rental can contain
old data. For inspection between awaits, pass a `ReadOnlyMemory<byte>` to a
synchronous helper and read its `Span` there. The compiler restricts
[span lifetimes](byte-views.md#before-an-await).

[LeasedCopy](../examples/LeasedCopy/README.md) rewinds both streams and
verifies each byte using a second window in the same rental. Run
`csxx run examples/LeasedCopy --release` to try it without any files.

## API and lifetime

| Method | Result and behavior |
| --- | --- |
| `ReadAsync(Memory<byte> destination)` | `Task<int>` with the count written into the range. Zero for an empty destination or EOF. |
| `WriteAsync(ReadOnlyMemory<byte> source)` | `Task` for the supplied range. A writable range converts to read-only. |
| Either call with a final `CancellationToken` | Uses the same overload semantics with cooperative cancellation. An explicit null token is invalid. |

These overloads use CSharpX tasks. C# libraries that depend on `ValueTask`
or its `AsTask` method need adjustment. The memory descriptor contains
a managed array reference, a byte offset and a length. Creating a range,
slicing it or passing it to a stream does not snapshot its payload.
`Memory<byte>.Empty` and `ReadOnlyMemory<byte>.Empty` represent empty ranges.
Existing [array overloads](streams.md#asynchronous-transfers) remain available.

- For a file, the existing [file worker pool](file-async.md) retains the
  file, cursor and backing storage until the underlying operation finishes.
  Opening a file is synchronous. Workers use blocking C file calls. A
  memory stream completes on the caller.
- Once an operation is accepted, leave the range untouched until completion.
  A cancellation request alone does not end the lease. Do not modify
  the source or inspect the destination while a worker can access it.
  Other aliases still share the same bytes.
- Disposing the memory owner prevents new loans, including transfers from
  previously captured ranges. An operation that already holds a lease can
  still finish. The pool cannot issue the same storage again while the
  operation or another live alias retains it. Reclamation also depends on
  collection. Keep the owner alive through normal completion and dispose
  it once. Repeated owner disposal is safe.
- A busy stream rejects a second operation, position change, close or
  async disposal with `InvalidOperationException`. Wait for the current
  task before closing. If job admission fails, retry after capacity is
  available. Zero-length and pre-canceled transfers require no job slot.
- If a transfer is still queued, cancellation can remove it before a
  file worker starts it. A compute worker can then finish the canceled
  task and release its lease even while the file worker is busy. This
  depends on compute-worker availability. An active operation checks
  cancellation between chunks.
- A canceled or failed transfer may leave a prefix transferred. Wait for
  the task's terminal result before inspecting the cursor or reusing the
  buffer. Cancellation cannot interrupt a blocking kernel call. A flush
  drains the C stream buffers. Durability after power loss is outside the
  API contract.

## Verification and measurement

Run the [native integration tests](../tests/leased_io.rs) from the checkout.

```sh
cargo test --locked --test leased_io
```

The suite covers empty files, partial blocks, admission failure, recovery
after a native write fault and cancellation. On Unix, a FIFO holds the
only file worker while the program submits transfers, disposes their
owners and rents more buffers. It checks close conflicts, cancellation,
data integrity and recovery both with and without GC stress. A queued
cancellation must finish while the FIFO still blocks the other transfers.

The [benchmark](../benchmarks/io_copy.py) requires macOS or Linux,
Python 3, Clang and a matching compiler. Use a new report path.

```sh
python3 benchmarks/io_copy.py --compiler target/release/csxx --output target/io-copy.json
```

The runner builds one [native executable](../benchmarks/io-copy/Program.csxx)
with `--release`. It uses one compute worker and one file worker. Each
buffer size is tested with synchronous `CopyTo`, one `CopyToAsync` call
per file, and a pooled read/write loop. The file-to-file `CopyToAsync`
path caps its native scratch block at 16 KiB even when asked for a larger
buffer. The memory loop rents once per file, awaits every operation and
includes the final EOF read in the job count. All variants use synchronous
open and close.

- Default requests use 4, 16, 64, 256 and 1,024 KiB. Each size has a large
  file, one file a byte below the request size, one a byte above it and a
  batch of small files including an empty one.
- Each launch must produce the expected file count, byte count and primary
  file-job count. Python checks the SHA-256 of **every** output outside
  the timer. The report records each input digest and all samples. The
  job count covers stream submissions. It does not count kernel calls or
  internal copies.
- The many-file cases also get a separate [GC profile](gc-profile.md)
  for each mode. The runner checks that the number of job heaps matches
  the submissions and every rental has a matching return. The report
  keeps managed counters and byte-pool statistics for those extra runs.
  A returned buffer may still be live, so returns need not be cache hits.
  When transfer timing is available, the report groups it by operation.
  Queue time runs from submission to dispatch. Worker time ends when
  the stream reservation is released. Resume time includes final GC,
  publication and scheduling up to continuation resumption. It excludes
  completions with no resumed continuation. A null timing means no
  measurement. Each stage includes a sample count, median and P95 for
  at least 20 samples. Profile timings include instrumentation costs.
- The default timing passes use one warmup and three measured rounds with
  rotated order. Wall time, CPU and peak RSS cover the whole child process,
  including open, close and shutdown. These are warm-cache copies with no
  `fsync`. They do not measure persistent writes.
- A separate probe launches a 1 MiB plus one byte copy and a 4 KiB copy
  on distinct, pre-opened streams. A monotonic clock measures the interval
  from just before the primary call through completion of the small
  `CopyToAsync`. Synchronous primary copying delays submission of the
  small request. For the other modes the small request is submitted after
  the first primary job, before awaiting it. Scheduling can allow the
  first job to finish before the second starts. The interval includes any
  submission delay, queueing, I/O and resumption. It excludes stream close.
  P95 uses rank `ceil(0.95 * N)` across the raw samples for each mode and
  size. Fewer than 20 samples suppress the estimate.
- `--smoke` runs a small correctness check. Avoid drawing performance
  conclusions from it. For longer runs, set `--mib`, `--files`, `--rounds`,
  `--warmups` and `--probes` explicitly. Compare the same inputs, file
  system, host, toolchain and scheduling limits.
