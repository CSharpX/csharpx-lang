# Native tasks

A static `async` method queues its entire body on the native worker pool.
The caller receives a task immediately after submission. An `await` on a
pending task suspends the current method and frees its worker for other
jobs. Completed tasks use a fast path. Each job owns a private heap.
Cancellation is cooperative.

## Starting workers

The first native worker starts under the pool lock so that a failed
start can reject submission. A compute submission can then publish its
job, reserve a worker slot and release the lock while the OS starts the
thread. Other workers can take queued work during that call. The pool
counts reserved slots against the worker limit, keeps an admitted job
runnable on expansion failure and waits for all starts before joining
threads at shutdown. This changes neither queue capacity nor ordering
guarantees.

Use `CSXX_PARALLEL_START=0` to keep thread creation under the lock for
comparison. The default is `1` for programs without blocking collections.
Blocking collection builds retain the serialized path to account for
replacement workers. I/O completion publishers also retain their existing
critical section. Worker creation remains lazy in both modes.

## Measure elapsed time

```csharp
using System;
using System.Diagnostics;
using System.Threading.Tasks;

long start = Stopwatch.GetTimestamp();
await Task.Delay(2);
long elapsed = Stopwatch.GetTimestamp() - start;
Console.WriteLine(elapsed * 1000.0 / Stopwatch.Frequency);
```

`Stopwatch` supplies both static `GetTimestamp()`, `GetElapsedTime(...)`,
`StartNew()`, and the read-only `long` value `Frequency` (fixed at
1,000,000,000 ticks per second, `IsHighResolution == true`) as well as
instance `Start()`, `Stop()`, `Reset()`, `Restart()`, `IsRunning`,
`Elapsed`, `ElapsedMilliseconds`, and `ElapsedTicks`. All readings use a
monotonic clock. Use differences on one host; do not persist absolute
readings, use them for UTC, or compare them across restarts.

Delays retain the fractional part of their start time. A positive delay
becomes eligible after its deadline, with no upper bound on scheduling
delay. On Windows, the first pending delay tries to allocate one shared
high-resolution waitable timer and one native waiter for the pool. If
allocation fails, workers use condition-variable timeouts. No system timer
resolution is changed. Run `python3 -B tools/verify_deadlines.py --compiler
target/release/csxx` from the checkout to check early wakeups, rearming
and cancellation. Its 256-sample summaries include submission, wakeup
and continuation costs. They provide diagnostics, not a latency guarantee.

## Run with one worker

The [continuations example](../examples/Continuations/Program.csxx) starts
two calculations, each of which awaits a timer, then prints `done 42`.

```sh
CSXX_WORKERS=1 csxx run examples/Continuations --release
```

In PowerShell, set `$env:CSXX_WORKERS = "1"` before running the command
and use `Remove-Item Env:CSXX_WORKERS` to restore the default.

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

This prints `42` and `10`. Both tasks are submitted before the first wait.
Writing `await Work.DoubleAsync(5)` followed by another such statement
would run the calls sequentially.

| Operation | Behavior |
| --- | --- |
| `static async Task Work()` | The worker returns no value. Use `return;` or reach the end. |
| `static async Task<T> Work(...)` | The worker returns a value of type `T`. Every normal exit must supply one. |
| `Task.Run(Work.Compute)` | Starts an accessible, parameterless static CSharpX method. Pass the method name without parentheses. |
| `Task.Run(() => Work.Compute())` | Evaluates the lambda on a worker. It can use local captures or await another task in an `async` body. |
| `Task.Run(static () => 42)` | Returns a literal on a worker. The `static` modifier is optional. |
| `Task.Delay(ms)` | Queues a timer for a nonnegative duration in milliseconds. A pending timer occupies no worker. |
| `Thread.Sleep(ms)` | Blocks this thread for the requested duration. Import `System.Threading`. |
| `await task` | Suspends if needed and yields a value for `Task<T>`. Valid at top level or in an `async` method. |
| [`Task.WhenAll(tasks)`](task-composition.md) | Complete after every input and retain the original order of typed results. |
| [`Task.WhenAny(tasks)`](task-composition.md) | Complete with the first finished handle. Other jobs continue independently. |
| [`GetContextAsync()` and `CloseAsync(body)`](http-server.md#asynchronous-requests) | Submit nonblocking socket operations to the listener loop. |
| [`ReadAsync()` and `WriteAsync(value)`](channels.md) | Wait for a channel item or space without parking a compute thread. |
| [`File.ReadAllTextAsync(path)`](file-async.md) | Read a file on a separate pool. The same pool supports binary operations, line reads, writes and text appends. |
| `task.Wait()` | Waits synchronously for completion and discards any return value. |
| `task.Result` | Waits synchronously for the result of a `Task<T>`. |
| `task.IsCompleted` | Reads a completion flag without waiting. A failed task is also complete. |

Use top-level statements or a `static async Task Main` or
`static async Task<int> Main` entry point. The entry body runs on the
initial thread and may take `string[] args`. A returned integer becomes the
process exit code. A synchronous method can return a task it obtained from
another call.

## Worker closures

`Task.Run` accepts parameterless expression and block lambdas. An `async`
worker can suspend. A synchronous expression that calls a task-returning
method forwards its result after the inner task finishes.

```csharp
using System;
using System.Threading;
using System.Threading.Tasks;

int count = 0;
int[] values = new int[2];
Func<int> next = () => Interlocked.Increment(ref count);
var first = Task.Run(next);
var second = Task.Run(async () => {
    await Task.Delay(1);
    values[1] = 42;
    return Interlocked.Increment(ref count);
});
values[0] = await first;
await second;
Console.WriteLine(count);
Console.WriteLine(values[1]);
```

This prints `2` and `42`. Either increment can run first. The [Probe
example](../examples/Probe/Program.csxx) uses the same pattern with real GETs.

| Capture | Semantics |
| --- | --- |
| `byte`, `int`, `long`, `bool`, `float`, `double` and enums | Reads and writes of each shared scalar are indivisible. Changes remain visible to the caller, sibling tasks and ordinary closures. |
| `string` | A mutable binding holds synchronized UTF-8 bytes. A read builds a string on the reader's heap. Null, empty and embedded NULs are distinct. |
| Vectors and rectangular arrays of those scalars | Element updates share one backing allocation. The binding cannot be reassigned or passed by reference. |
| `CancellationToken` and `CancellationTokenSource` | Each job has a local wrapper. Capturing the source also grants the worker permission to call `Cancel()`. The binding cannot be reassigned. |
| [`Channel<T>`, `ChannelReader<T>`, `ChannelWriter<T>`](channels.md) | Workers share the native channel through private handles. |
| [`ConcurrentQueue<T>`](concurrent-queue.md) and [`BlockingCollection<T>`](bounded-queue.md) | Each worker receives a wrapper over the same native queue. The binding cannot be reassigned. |
| Local `Action` or `Func<TResult>` passed directly to `Task.Run` | Initialize it with a single parameterless lambda in the same method and leave it unchanged. The compiler generates a worker entry using those same bindings. |

Immutable scalar and string inputs can be copied at launch. Mutable captures
retain a private wrapper per heap over reference-counted native storage.
No live GC header or stack address is shared. Ordinary `count++`, `+=` and
`??=` are separate reads and writes. A concurrent update can be lost.
Use `System.Threading.Interlocked` for sequentially consistent operations
on `ref int` and `ref long`. `Increment`, `Decrement` and `Add` return the
new value. `Exchange` and `CompareExchange(ref location, value, comparand)`
return the previous value. `Read` takes `ref long`. Await the jobs before
reading the complete result. Do not use unsynchronized reads as a lock.

A `for` counter is one binding. Declare a local inside the loop for a stable
per-job index. A `foreach` variable is already a fresh read-only value.
`static` lambdas cannot capture locals. The maximum is 64 inputs per job.
Generic captures are checked again after specialization. `CSXX2027` covers
unsupported captures, including `this`, mutable class graphs, lists,
arrays of references, pointers, `ref` parameters and reassigned delegates.
Pass selected fields as locals, or construct the object on the worker.
A public async method still uses the explicit parameter rules below.

## What can suspend

LLVM splits a method that contains an `await` into native code that starts
the method and code that resumes it. The coroutine frame retains live
locals, temporary values, GC root frames and pending `finally` exits. The
scheduler registers a dependency only after the method yields. It checks
again for completion during registration to avoid missing a wakeup.
Once the dependency is ready, a worker restores the private heap and
exception state before resuming the method. No collector runs on that heap
while the method is suspended.

- A resumed worker method may run on a different OS thread. External C
  thread-local data may persist across unrelated jobs. Do not rely on
  thread affinity or hold a thread-owned lock across an `await`.
- Top-level statements and `async Main` resume on the initial thread.
  The process waits there for the next dependency while the pool runs.
  There is no UI synchronization context.
- `Task.Delay` uses a shared queue ordered by monotonic deadlines. Timer
  resolution and worker availability affect when a continuation runs.
- `Thread.Sleep`, synchronous file and network calls, and native code can
  block a worker. When every worker is blocked, ready tasks cannot run.
- [BlockingCollection waits](bounded-queue.md#progress-on-the-worker-pool)
  retain the calling stack and its private heap. If the last available
  worker would block, the scheduler can start a bounded replacement.
  Use [channels](channels.md) for asynchronous waits.
- `.Wait()` and `.Result` keep the caller on its native stack. A waiting
  pool worker can execute other jobs until its dependency completes.
  Exceeding 64 nested synchronous waits on one worker is a fatal error.
  Prefer `await` for chains of dependent tasks.

## Pool capacity and shutdown

The runtime starts compute workers on demand and keeps them until normal
shutdown. The first HTTP request starts a separate [completion loop](http-async.md).
Native network libraries can also use their own threads. The scheduler reads
these decimal settings at the first task submission. Invalid settings are
fatal configuration errors.

| Environment variable | Range | Default | Effect |
| --- | --- | --- | --- |
| `CSXX_FILE_WORKERS` | 1–32 | 4 | Maximum [file workers](file-async.md). Read on first file submission. |
| `CSXX_WORKERS` | 1–128 | 128 | Compute worker limit for normal dispatch. Blocking collection waits may need up to eight additional threads, subject to the absolute limit of 128. |
| `CSXX_MAX_JOBS` | 1–65,536 | 65,536 | Maximum unfinished jobs, including suspended continuations, pending timers, detached jobs, file operations and HTTP transfers. |
| `CSXX_QUEUE_TIMEOUT_MS` | 0–60,000 | 5,000 | Maximum wait in milliseconds for a fresh compute submission from the initial thread when 256 compute jobs are running or queued. Zero rejects immediately. |

At the job limit, new submissions fail immediately. Existing jobs can resume
and finish. Nested submissions, file operations and HTTP transfers bypass the compute queue
wait but still need a job slot. Leave room for each dependency. For example,
an async worker that calls `Task.Delay` needs a second slot for the timer.

A full queue at the deadline, an exhausted job limit or failure to start
the first compute worker raises `System.InvalidOperationException` at the
call site. The rejected call creates no task and starts no user work or
HTTP transfer. Arguments have already been evaluated. If a worker lets this
exception escape, awaiting its task rethrows it as usual.

If the OS prevents the compute pool from expanding, existing workers keep
processing admitted jobs. Memory allocation failure and failure to start
the HTTP completion loop remain fatal.

Keep the submission inside the `try` block. A service can shed work or
wait for an existing job to finish before retrying. This example holds the
only slot until cancellation when run with `CSXX_MAX_JOBS=1`.

```csharp
using System;
using System.Threading;
using System.Threading.Tasks;

var stop = new CancellationTokenSource();
var first = Task.Run(() => {
    while (!stop.Token.IsCancellationRequested) Thread.Sleep(1);
});
try
{
    await Task.Delay(1);
}
catch (InvalidOperationException error)
{
    Console.WriteLine(error.Message);
}
finally
{
    stop.Cancel();
}
await first;
Console.WriteLine(await Task.Run(() => 42));
```

Dropping a task handle allows collection to detach the job. It can still
run, await dependencies and perform cleanup. The runtime disposes of its
private graph after the job finishes. Normal shutdown waits for every
outstanding job, including abandoned jobs and their descendants, then
joins all workers. A job that never finishes can prevent process exit.

## Task allocation pressure

Each heap accumulates charges for new jobs. The runtime charges 64 KiB
per launch plus copied argument allocations toward a 1 MiB threshold.
Small calls can therefore share one collection across at most 16 launches.
A job returning a graph of at least 64 KiB advances a shared generation.
A heap that has not seen that generation requests a collection on its next
launch. No worker reads a live peer's object list. Normal allocation
thresholds and `CSXX_GC_STRESS=1` still apply, and actual collection
remains at compiler safepoints. The charge is a scheduling hint. It
neither reserves that much memory nor limits a job's native allocations.

When `Task.WhenAll` or `Task.WhenAny` allocates a native notification
graph, the caller's heap also charges the sizes of the signal, job
and observer array toward the same threshold. Allocation excludes cached
handles and counts each adjacent run of identical handles once. During
registration each pending job gets at most one observer per group, even
when its handles are interleaved. A collection can then
unsubscribe discarded groups even on a large live heap. Inputs continue
running and reachable groups stay subscribed. The [cached completion
paths](task-composition.md#runtime-limits) allocate no notification graph.
These native bytes stay outside [managed allocation counts](gc-profile.md#schema-1).

The [task GC benchmark](performance.md#sqlite-connection-reuse-and-task-gc-in-019)
compares this policy with the 0.18 behavior on a retained object graph.

## Regression checks

`tests/continuations.rs` runs Debug and Release programs with one and four
workers, with and without GC stress. A parked job awaits a long, cancellable
timer. A sibling must finish before the caller cancels the timer. The test
also checks 160 nested async calls, temporary references across waits,
exceptions and asynchronous cleanup. `tests/native/tasks.c` checks abandoned
continuations, heap disposal and timer progress with 512 pending jobs
waiting for external completions. It checks that a rejected job retains
no shared arguments. `tests/task_capacity.rs` exercises the queue deadline,
the job limit and recovery after nested and HTTP submission failures.

```sh
cargo test --locked --test continuations --test tasks --test task_capacity --test cancellation --test http --test listener
python3 tools/verify_tasks.py --compiler target/debug/csxx
```

The native test script targets macOS and Linux. Pass `--compiler` to test
generated LLVM continuations alongside the native runtime. Use
`--sanitize address` or `--sanitize thread` to instrument both with Clang.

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

These historical macOS 26.6.2 arm64 results with Apple Clang 21.0.0
predate the continuation scheduler. Rerun the benchmark for the current build.

| Jobs per batch | 0.8 median | 0.11 median | 0.8 workers | 0.11 workers |
| --- | ---: | ---: | ---: | ---: |
| 1 | 55.51 ms | 20.28 ms | 4,096 | 1 |
| 8 | 37.16 ms | 20.67 ms | 4,096 | 8 |

The workload emphasizes task submission, result transfer and waits. Thread
scheduling and machine load affect timings. These figures do not predict
application throughput or the latency of network requests.

## Cross-thread values and errors

- A named async method receives at most 64 arguments. It copies `bool`, `byte`, `int`, `long`,
  `float`, `double`, enums, nullable strings and `CancellationToken` values.
  A string is copied by byte length, including embedded NULs. An explicit
  `ConcurrentQueue<T>`, `BlockingCollection<T>`, channel or channel endpoint argument shares its native state. Other mutable objects, arrays, tasks, struct
  arguments, `ref`, `out` and pointers are invalid as explicit async inputs.
- Results may be scalars, strings, classes, interfaces or arrays. After the
  job finishes, the waiting thread takes ownership of the reachable graph.
  Later waits on the same handle see the same object. Inline struct results
  and direct nested `Task<Task<T>>` results from worker methods are unsupported.
  The [`WhenAny`](task-composition.md) promise returns an existing local handle.
- Explicit exceptions and [recoverable faults](runtime-faults.md) travel with the task. Every wait rethrows the original
  exception on the waiting thread. Use `try`, `catch` and `finally` there.
  Failure to observe a discarded task leaves its exception unreported.
- Keep the handles and explicitly await tasks whose completion matters.
  Collection of a handle does not cancel its job.
- A null task raises `NullReferenceException`. Negative durations raise
  `ArgumentOutOfRangeException` synchronously for `Thread.Sleep` and on the
  timer task for `Task.Delay`. See [runtime faults](runtime-faults.md).
- Instance `async` methods are supported on `struct` values and immutable receivers. `async void`, shared arbitrary mutable object graphs, and general monitor `lock` blocks remain outside the subset.
  Files, consoles and native C libraries remain process resources. Only call
  thread-safe native code from concurrent workers.

For example, `static async Task Edit(int[] items)` fails type checking.
Use `Task.Run(() => items[0] = 42)` to update a captured scalar array, `ImmutableArray<int>` for zero-copy read-only sharing, or `Task.RunScoped` for structured borrows.

## ValueTask, async streams and worker transfer

An `async ValueTask<T>` method can return a synchronous result inline.
Creating the value does not require a separate task object. Work performed
by the method, suspension, fault storage and `AsTask()` can allocate.

A throw in the method, including before its first suspension, returns a
faulted value. The caller can run its next statement before `await` observes
the error. This also applies to cancellation raised by the method. Exceptions
in the caller's argument expressions still propagate immediately.
`Task.FromException(ex)` and `Task.FromException<T>(ex)` create completed
faulted tasks. A null exception raises `ArgumentNullException` at the call.

### Native task results

For a direct `NativeBuffer<T>` or `NativeArena` argument, launching a
worker transfers a generation. This also applies to a worker capture and
to `Task.FromResult`. End any outstanding borrows before submission. If
admission fails the packet releases its native arguments. A worker that
accepts a handle should use `using` and return a new generation with `Move()`.

```csharp
using System;
using System.Buffers;
using System.Threading.Tasks;

using var source = NativeBuffer<int>.Allocate(1);
source[0] = 42;
var pending = Task.FromResult(source.Move());
using var result = await pending;
Console.WriteLine(result[0]);
```

`IsCompleted`, `Wait()` and `WhenAny` leave the result available.
The first typed `await` or `.Result` takes it. Another retrieval raises
`ObjectDisposedException` and leaves that handle intact. Collection of an
unclaimed result releases the native allocation. Dispose the received handle
explicitly. Ordinary task results remain repeatable.

A copyable `ValueTask<T>` cannot store one of these native owners inline
(`CSXX2024`). Return `Task<T>` instead. Await each native result separately
instead of collecting owners in a typed `Task.WhenAll` array (`CSXX2035`).
For a pipeline see [native channel ownership](channels.md#native-ownership).

### Streams and worker inputs

- **Async streams (`IAsyncEnumerable<T>` & `await foreach`)**: Combine `await` and `yield return` / `yield break` inside `async IAsyncEnumerable<T>` methods and consume items incrementally via `await foreach (var item in stream)` (see also synchronous `yield return` `IEnumerable<T>` iterators in the [language guide](language.md)).
- **`ImmutableArray<T>`, `NativeArena.Move()`, and `Task.RunScoped`**:
  - `System.Collections.Immutable.ImmutableArray<T>` snapshots input arrays, including the legacy `clone = false` constructor. `ToArray()` returns a separate copy. This is a shallow snapshot. Use immutable elements for worker and channel transfer. The backing field is private.
  - Move `NativeBuffer<T>` and `NativeArena` handles via `.Move()`. [Generation checks](memory.md#hybrid-native-buffers-nativearena-and-mustdispose-linear-raii) protect both types. `NativeArena` also has compile-time disposal checks. See [channel ownership](channels.md#native-ownership) for canceled and failed transfers.
  - `Task.RunScoped(...)` runs one or more worker lambdas within a joined lexical scope so workers can read parent `ReadOnlyMemory<T>` and `ImmutableArray<T>` slices directly with zero heap copying while guaranteeing every worker completes before the caller frame exits.

## Cooperative cancellation

A `CancellationTokenSource` controls cancellation. Pass its `Token` to a
worker. Calling `Cancel()` sets a one-way flag. Repeating the call is safe.
The worker must read `IsCancellationRequested` or call
`ThrowIfCancellationRequested()`. The two-argument `Task.Delay` checks the
flag before waiting and again when it resumes. It registers one monotonic
deadline when the delay job runs. Canceling the token immediately queues
its parked timers for resumption. No periodic polling is needed. Worker
availability and OS scheduling still affect when the checks run. A delay
is unsuitable for enforcing a hard deadline on a blocking system call.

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

Each worker receives a local wrapper. The wrappers share reference-counted
native state with a cancellation flag and a list of pending timers.
CSharpX represents `CancellationToken` as a sealed reference
type. Obtain one from a source. Do not use reference identity to compare
tokens across heaps. Cancellation that throws follows normal exception and
`finally` rules. A task that returns after reading the flag can still succeed.

Keep handles live until requesting cancellation and waiting for completion.
Abandoning a task does not signal it. Shutdown may block
indefinitely if a worker is waiting for a signal the caller never sends.
The [HTTP client](http-async.md) checks tokens during in-flight transfers.
Cancellation cannot interrupt `Thread.Sleep` or arbitrary synchronous code.
There is no forced thread abort, callback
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

The client snapshots the URL, method, body, media type and timeout.
`GetAsync`, `PostAsync` and `SendAsync` accept an optional trailing
`CancellationToken` through overloads. One native loop multiplexes transfers.
The scheduler queues the response for decoding on a compute worker after
transport completion. Synchronous HTTP calls still block their caller.
See [asynchronous HTTP](http-async.md) for cancellation, timeouts and
platform limits.

The one-worker loopback test in `tests/listener.rs` keeps the HTTP response
pending while awaiting a timer, checks the request is still in flight and
then sends the response. `tests/http.rs` withholds responses until 24 POSTs
arrive, then checks cancellation of a live request and shutdown with
unobserved requests.

Request shape and timeout checks can fail at the call site. Transport
exceptions surface on wait. HTTP error statuses are readable responses
until `EnsureSuccessStatusCode()` is called.
See the [JSON guide](json.md) and [HTTP limits](language.md#http-client).
