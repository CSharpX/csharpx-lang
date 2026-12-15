# Recovering from runtime faults

Since the 0.14 preview, generated LLVM checks and selected native helpers
raise typed exceptions. A handler can recover from a malformed value,
a failed file operation or a fault in a worker. Catch the narrowest
exception that your program can handle. A broad `catch (Exception)`
can also intercept cancellation. `OperationCanceledException` derives
from `SystemException`, so catch it before either base class if you need
to distinguish cancellation. The native `System.Net.HttpListenerException`
also derives from `SystemException`. The preview omits the intermediate
.NET platform exception types.

```csharp
using System;
using System.Threading.Tasks;

try
{
    var reading = Task.Run(() => int.Parse("bad"));
    Console.WriteLine(await reading);
}
catch (FormatException error)
{
    Console.WriteLine("Skipped an invalid reading");
}
finally
{
    Console.WriteLine("Finished");
}
```

The program prints both lines. Run
`csxx run examples/ResilientBatch --release` for a
[complete CLI](../examples/ResilientBatch/README.md) that processes
additional readings after a fault.

## Which errors can be caught?

Names in the table are in `System` unless qualified. This table describes
the supported operations. CSharpX implements a subset of the .NET APIs.

| Operation | Exception |
| --- | --- |
| Checked runtime integral addition, subtraction, multiplication, negation, update or conversion outside the target range | `OverflowException` |
| Invalid `ReadOnlySpan<byte>` slice or constructor range | `ArgumentOutOfRangeException` |
| Invalid `ReadOnlySpan<byte>` index | `IndexOutOfRangeException` |
| Integer division or remainder with a zero divisor | `DivideByZeroException` |
| Minimum signed integer divided by −1 or used with remainder by −1, or `Math.Abs` of the minimum signed integer | `OverflowException` |
| Negative array dimension or a rectangular array with more than `int.MaxValue` elements | `OverflowException` |
| Invalid vector index, rectangular coordinate or `GetLength` axis | `IndexOutOfRangeException` |
| Null object receiver, null array or string member access, null task access or `throw null` | `NullReferenceException` |
| Malformed numeric input to `Parse` | `FormatException` |
| Out-of-range decimal integer input to `byte.Parse`, `int.Parse`, `uint.Parse`, `long.Parse` or `ulong.Parse` | `OverflowException` |
| Null numeric input, null search string in `Contains` or `Replace`, null array in `string.Join` or null dictionary key | `ArgumentNullException` |
| Empty search string in `Replace` or a duplicate `Dictionary.Add` | `ArgumentException` |
| Invalid substring range, including a boundary inside a surrogate pair | `ArgumentOutOfRangeException` |
| Negative list or dictionary capacity, or invalid list index | `ArgumentOutOfRangeException` |
| Dictionary indexer read of a missing key | `System.Collections.Generic.KeyNotFoundException` |
| Invalidated list or dictionary iteration, or a collection capacity guard | `InvalidOperationException` |
| Null file path | `ArgumentNullException` |
| Empty path or one containing an embedded NUL | `ArgumentException` |
| Opening a file for reading returns `ENOENT` | `System.IO.FileNotFoundException` |
| Opening a directory as a file or receiving `EACCES` or `EPERM` | `UnauthorizedAccessException` |
| Other file open, read, write or close errors, or invalid UTF-8 file contents | `System.IO.IOException` |
| Negative `Thread.Sleep` duration, or negative duration in the body of `Task.Delay` | `ArgumentOutOfRangeException` |
| [Scheduler rejection](tasks.md#pool-capacity-and-shutdown), including HTTP and file submission | `InvalidOperationException` |

`File.Exists` returns `false` for an invalid or missing path. The file
exception mapping depends on the host C library. A failed write can leave
partial output. Catching an exception does not roll back earlier effects.
`TryParse` and `TryGetValue` still return `false` on ordinary failures.

[Task groups](task-composition.md#completion-and-errors) reject a null sequence,
a null element or an empty `WhenAny` at the call site. A group can also
propagate errors from its inputs. [Asynchronous file operations](file-async.md)
report path and argument validation errors synchronously. Observe the returned
task for operation errors and cancellation.

## Propagation and cleanup

- Both `DivideByZeroException` and `OverflowException` derive from
  `ArithmeticException`. The two specific argument errors derive from
  `ArgumentException`. `FileNotFoundException` derives from `IOException`.
  Each of these families derives from `SystemException` and ultimately
  `Exception`. A catch for a base type makes a later catch for its subtype
  unreachable. The compiler reports `CSXX2022`.
- A fault exits the expression before a placeholder result can be used.
  A direct array assignment evaluates its right side before checking the
  destination. A compound assignment reads the old value first.
- `throw;` rethrows the original object. A `finally` runs while the
  exception is pending and can itself suspend. A new exception escaping
  cleanup replaces the original. A handler inside the cleanup can handle a
  second fault without losing the first.
- A worker stores the exception with its task. Repeated `await`, `Wait()`
  or `Result` operations on that handle rethrow the same exception object.
  Synchronous waits can block a thread. Discarding a faulted task leaves
  its exception unreported. Keep and observe all tasks that matter.
- Submission errors occur synchronously before a new task exists. A
  negative delay faults the timer task when it executes. A pre-canceled
  token can be observed first. The value −1 does not request an infinite
  sleep in this preview.

## Native implementation and limits

The compiler tracks faulting operations through calls. A program with a
handler, a `finally` or a task boundary installs an immutable table of
concrete exception class tags before starting workers. The native helpers
allocate the same single-message object shape as the built-in exception
classes. A per-thread pending pointer, saved handler state and completed
task results keep exceptions reachable by the collector. The
[soak test](soak.md) checks repeated waits and cleanup with active GC.

An uncaught exception on the main thread prints a diagnostic to standard
error and exits with status 1. In a program with no handler, cleanup or
worker boundary the compiler can use direct failure checks. Error text,
constructor arguments and timing can differ from .NET. The built-in
classes expose `Message` and zero-argument and message constructors.
There are no exception filters, inner exceptions, parameter-name
properties, aggregate wrappers or managed stack traces.

Allocation failures, oversized native text buffers, console I/O and
encoding failures, invalid runtime configuration, some native resource
failures and internal invariant violations can still terminate the
process without cleanup. This mechanism cannot recover from invalid
native pointers, OS signals or failures inside arbitrary linked C code.
Integer addition, subtraction and multiplication wrap at runtime outside [checked contexts](numerics.md).
Floating-point division follows IEEE arithmetic.
