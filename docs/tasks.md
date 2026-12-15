# Native tasks in the 0.8 preview

A call to a static `async` method starts a native worker immediately. The
caller can keep working or launch a second task. `await` **blocks the calling
thread** until a result or exception is available. This preview supports
parallel work with isolated heaps. It has no continuation scheduler, thread
pool, cancellation tokens or event loop.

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

## Cross-thread values and errors

- A worker receives at most 64 arguments. It copies `bool`, `int`, `long`,
  `float`, `double` and nullable string values. A string is copied by byte
  length, including embedded NULs. Mutable objects, arrays, tasks, struct
  arguments, `ref`, `out` and pointers cannot be passed into a worker.
- Results may be scalars, strings, classes, interfaces or arrays. After the
  worker exits, the waiting thread takes ownership of the reachable graph.
  Later waits on the same handle see the same object. Inline struct results
  and direct nested `Task<Task<T>>` results are unsupported.
- Explicit exceptions travel with the task. Every wait rethrows the original
  exception on the waiting thread. Use `try`, `catch` and `finally` there.
  Failure to observe a discarded task leaves its exception unreported.
- Unreachable handles are joined during collection or normal shutdown. A
  collection can block on an abandoned worker. Keep the handles and explicitly
  await tasks whose completion matters.
- Each call consumes a native thread, including nested calls and delays.
  Keep the work bounded. Exceeding 128 active workers, thread creation failure,
  waiting on a null task or a negative sleep duration is a fatal runtime error.
- Closures, lambdas, instance `async` methods, `async void`, shared mutable
  managed objects and synchronization primitives for shared memory are
  outside the subset. Files, consoles and native C libraries remain process
  resources. Only call thread-safe native code from concurrent workers.

For example, `static async Task Edit(int[] items)` fails type checking
because it would expose the caller's array to the worker. Pass serialized
data or a file name and return the new array instead.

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
