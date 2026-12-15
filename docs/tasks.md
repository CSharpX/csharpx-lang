# Native tasks

Calling a static `async` method submits work to a pool of native threads.
The caller can keep working or submit a second task. Each job has a private
heap. `await` **blocks the calling thread** until a result or exception is
available. Cancellation is cooperative. The preview has no continuation
scheduler or event loop.

## Run two batches

From the repository or extracted SDK root, run the [stock change
example](../examples/Async/Program.csxx) with `csxx` on your path.

```sh
csxx run examples/Async --release
```

The program parses two JSON arrays on independent workers. The caller waits
for both totals and serializes the report.

```json
{"first":12,"second":6,"total":18}
```

Try `csxx run examples/Async -- first.json second.json` with two UTF-8 files,
each containing an array of signed 32-bit integers. The workers accumulate
64-bit totals. A missing file or invalid JSON prints a diagnostic and exits
with status 1.

## Start and observe tasks

```csharp
using System;
using System.Threading;
using System.Threading.Tasks;

Task<int> left = Task.Run(Work.Compute);
Task<int> right = Work.DoubleAsync(5);
int sum = await left + await right;
Console.WriteLine(sum);
Console.WriteLine(right.Result);

static class Work
{
    public static int Compute()
    {
        Thread.Sleep(1);
        return 32;
    }

    public static async Task<int> DoubleAsync(int value)
    {
        await Task.Delay(1);
        return value * 2;
    }
}
```

This prints `42` and `10`. Both workers start before the first wait.
Writing `await Work.DoubleAsync(5)` followed by another such statement
would run the calls sequentially.

| Operation | Behavior |
| --- | --- |
| `static async Task Work()` | The worker returns no value. Use `return;` or reach the end. |
| `static async Task<T> Work(...)` | The worker returns a value of type `T`. Every normal exit must supply one. |
| `Task.Run(Work.Compute)` | Starts an accessible, parameterless, synchronous static CSharpX method. Pass the method name without parentheses. |
| `Task.Run(() => Work.Compute())` | Calls the synchronous static method on a worker. Arguments must be literals. |
| `Task.Run(static () => 42)` | Returns a literal on a worker. The `static` modifier is optional. |
| `Task.Delay(ms)` | Starts a worker that sleeps for a nonnegative duration in milliseconds. |
| `Thread.Sleep(ms)` | Blocks this thread for the requested duration. Import `System.Threading`. |
| `await task` | Waits for completion and yields a value for `Task<T>`. Valid at top level or in an `async` method. |
| `task.Wait()` | Waits for completion and discards any return value. |
| `task.Result` | Waits for the result of a `Task<T>`. |
| `task.IsCompleted` | Reads a completion flag without waiting. A failed task is also complete. |

Use top-level statements or a `static async Task Main` or
`static async Task<int> Main` entry point. The entry body runs on the
initial thread and may take `string[] args`. A returned integer becomes the
process exit code. A synchronous method can return a task it obtained from
another call.

## Expression lambdas

Inside `Task.Run`, a parameterless lambda can return a numeric, Boolean or
string literal, or call a synchronous static CSharpX method. The compiler
checks the target's visibility and selects the overload before generating
the worker. Method exceptions surface at the wait.

```csharp
using System;
using System.Threading.Tasks;

var first = Task.Run(() => Report.Format("total", 42));
var second = Task.Run(static () => -7);
Console.WriteLine(await first);
Console.WriteLine(await second);

static class Report
{
    public static string Format(string label, int value) => label + "=" + value;
}
```

The method call can take signed numeric literals, `true`, `false`, string
literals and `null` for supported reference parameters. A bare `null` body
cannot determine a result type. Captured variables, instance receivers,
block bodies, nested calls in arguments and arithmetic expressions such as
`Task.Run(() => x + 1)` are unsupported. To use a runtime value, pass it as
an explicit argument to a static `async` method.

## Pool capacity and shutdown

The runtime adds a native thread when no worker is available, up to 128
threads per process. Jobs run in parallel even when earlier jobs block on
I/O. The pool keeps idle workers until normal shutdown. Each job resets
its collector, exception state and roots before publishing the result.
Thread-local data owned by external C code may persist between jobs.

The initial thread can queue up to 128 additional jobs in submission order.
When all 256 slots are occupied, submitting another job waits for capacity.
If no slot opens for five seconds, the runtime reports a fatal error.
A nested launch needs a free worker slot immediately. At 128 outstanding
jobs it fails instead of risking a deadlock between waiting parents and
queued children. Include nested calls and `Task.Delay` in your concurrency
budget. Avoid waiting for signals from jobs that are still queued.

Normal shutdown waits for outstanding jobs, disposes their remaining
graphs and joins all pool threads. Idle workers retain their native stacks
and OS handles until then. The runtime releases a completed job's native
storage when its owner waits, collects the handle or shuts down.

## Measure worker reuse

The [benchmark](../benchmarks/tasks.py) builds the same
[CSharpX program](../benchmarks/tasks/Program.csxx) in Release mode with
each compiler. It runs 4,096 short integer calculations individually and in
batches of eight. A small native helper counts distinct workers using
thread-local storage. Each run must return the expected checksum.

```sh
cargo build --locked --release
python3 benchmarks/tasks.py --baseline target/benchmarks/base08/csxx --repeats 11
```

For the baseline, use the `csxx` executable built from revision `ff571b9`
and adjust its path in the command. Omit `--baseline` to measure only the
current compiler. The runner discards one warmup per build and batch size,
alternates execution order and reports median whole-process time including
startup and shutdown. GC stress and statistics are disabled.

One local macOS 26.6.2 arm64 run with Apple Clang 21.0.0 gave these results.

| Jobs per batch | 0.8 median | 0.11 median | 0.8 workers | 0.11 workers |
| --- | ---: | ---: | ---: | ---: |
| 1 | 55.51 ms | 20.28 ms | 4,096 | 1 |
| 8 | 37.16 ms | 20.67 ms | 4,096 | 8 |

The workload emphasizes task submission, result transfer and waits. Thread
scheduling and machine load affect timings. These figures do not predict
application throughput or the latency of network requests.

## Cross-thread values and errors

- A worker receives at most 64 arguments. It copies `bool`, `int`, `long`,
  `float`, `double`, nullable strings and `CancellationToken` values. A string is copied by byte
  length, including embedded NULs. Mutable objects, arrays, tasks, struct
  arguments, `ref`, `out` and pointers cannot be passed into a worker.
- Results may be scalars, strings, classes, interfaces or arrays. After the
  job finishes, the waiting thread takes ownership of the reachable graph.
  Later waits on the same handle see the same object. Inline struct results
  and direct nested `Task<Task<T>>` results are unsupported.
- Explicit exceptions travel with the task. Every wait rethrows the original
  exception on the waiting thread. Use `try`, `catch` and `finally` there.
  Failure to observe a discarded task leaves its exception unreported.
- Unreachable handles are joined during collection or normal shutdown. A
  collection can block on an abandoned worker. Keep the handles and explicitly
  await tasks whose completion matters.
- Thread creation failure, waiting on a null task and a negative sleep
  duration are fatal runtime errors.
- Closures, instance `async` methods, `async void`, shared mutable
  managed objects and synchronization primitives for shared memory are
  outside the subset. Files, consoles and native C libraries remain process
  resources. Only call thread-safe native code from concurrent workers.

For example, `static async Task Edit(int[] items)` fails type checking
because it would expose the caller's array to the worker. Pass serialized
data or a file name and return the new array instead.

## Cooperative cancellation

A `CancellationTokenSource` belongs to the caller. Pass only its `Token` to a
worker. Calling `Cancel()` sets a one-way flag. Repeating the call is safe.
The worker must read `IsCancellationRequested` or call
`ThrowIfCancellationRequested()`. The two-argument `Task.Delay` checks the
flag before and after sleeping and between slices of at most 5 ms. Operating
system scheduling can add delay.

```csharp
using System;
using System.Threading;
using System.Threading.Tasks;

var source = new CancellationTokenSource();
Task pending = Task.Delay(10000, source.Token);
source.Cancel();
try
{
    await pending;
}
catch (OperationCanceledException)
{
    Console.WriteLine("Canceled");
}
```

Each worker receives a local wrapper. Only a reference-counted native flag
is shared. The preview represents `CancellationToken` as a sealed reference
type. Obtain one from a source. Do not use reference identity to compare
tokens across heaps. Cancellation that throws follows normal exception and
`finally` rules. A task that returns after reading the flag can still succeed.

Keep handles live until requesting cancellation and waiting for completion.
Abandoning a task does not signal it. A collector or shutdown may block
indefinitely if a worker is waiting for a signal the caller never sends.
Cancellation cannot interrupt a running HTTP request, `Thread.Sleep` or
arbitrary synchronous code. There is no forced thread abort, callback
registration, `CancelAfter`, `Dispose` or separate canceled-task status.

## HTTP and JSON

The [HTTP CLI](../examples/Http/Program.csxx) uses `GetAsync` and `SendAsync`.
The following program sends a JSON array to a URL passed on the command
line. The endpoint must accept a POST and return a JSON document.

```csharp
using System;
using System.Net.Http;
using System.Text;
using System.Text.Json;

if (args.Length != 1) return 2;
var client = new HttpClient();
string data = JsonSerializer.Serialize(new int[] { 2, 3 });
var content = new StringContent(data, Encoding.UTF8, "application/json");
try
{
    var response = await client.PostAsync(args[0], content);
    var root = JsonDocument.Parse(response.EnsureSuccessStatusCode().Body).RootElement;
    Console.WriteLine(root.GetRawText());
    return 0;
}
catch (Exception error)
{
    Console.Error.WriteLine(error.Message);
    return 1;
}
```

The client snapshots the URL, method, body, media type and timeout. The
worker runs a blocking native transport. Request shape and timeout checks
can fail at the call site. Transport exceptions surface on wait. HTTP error
statuses are readable responses until `EnsureSuccessStatusCode()` is called.
See the [JSON guide](json.md) and [HTTP limits](language.md#http-client).
