# Task.WhenAll and Task.WhenAny

Use `Task.WhenAll` when every result matters and `Task.WhenAny` when the
first completion should trigger another action. Both methods register a
group on the caller's heap. They can observe the same task at the same
time and they preserve the identity of every handle.

```csharp
using System;
using System.Threading.Tasks;

var left = Task.Run(() => 19);
var right = Task.Run(() => 23);
Task<int[]> all = Task.WhenAll(left, right);
Task<Task<int>> any = Task.WhenAny(left, right);

Task<int> winner = await any;
int first = await winner;
int[] answers = await all;
Console.WriteLine(first == answers[0] || first == answers[1]);
Console.WriteLine(answers[0] + answers[1]);
```

This prints `True` and `42` with one compute worker or many. Either
calculation can finish first. `await any` returns the handle itself.
The second await gets the handle's value or rethrows its failure.

## Supported calls

| Input | Return of `Task.WhenAll` | Return of `Task.WhenAny` |
| --- | --- | --- |
| One or more `Task<T>` handles with the same `T` | `Task<T[]>` | `Task<Task<T>>` |
| `Task` handles or handles with different result types | `Task` | `Task<Task>` |
| A `Task<T>[]`, `List<Task<T>>` or `IEnumerable<Task<T>>` | `Task<T[]>` | `Task<Task<T>>` |
| A `Task[]`, `List<Task>` or `IEnumerable<Task>` | `Task` | `Task<Task>` |

Pass separate arguments, a single vector or sequence, or a collection
expression such as `Task.WhenAll([left, right])`. Explicit type arguments
such as `Task.WhenAny<int>(left, right)` require an exact match.
`Task<int>` and `Task<long>` together select the non-generic overload.
An individual `Task<T>` can be assigned to `Task` with no change to its
identity. The reverse conversion and conversions between mutable task
array types are unsupported.

The line-writing APIs also accept collection expressions. For example,
`await File.WriteAllLinesAsync("rows.txt", ["apple", "pear"]);` uses the
parameter's `string[]` type. Use `[]` for an empty input. Spread elements
such as `[..rows]` remain unsupported.

Inputs are evaluated left to right. A supported sequence is enumerated
once at the call, even if the group is never awaited. A deferred LINQ
query that starts work will submit that work during enumeration. Later
changes to the input array or list cannot change the group.

```csharp
using System;
using System.IO;
using System.Linq;
using System.Threading.Tasks;

await Task.WhenAll(
    File.WriteAllTextAsync("first.txt", "apple"),
    File.WriteAllTextAsync("second.txt", "pear"));

string[] paths = ["first.txt", "second.txt"];
var reads = paths.Select(path => File.ReadAllTextAsync(path));
string[] texts = await Task.WhenAll(reads);
Console.WriteLine(string.Join(", ", texts));
```

This writes two files in the current directory and prints `apple, pear`.
The two reads start only after both writes have completed. Start a bounded
batch if the input could exceed the [job limit](tasks.md#pool-capacity-and-shutdown).
A submission or enumeration error can occur before a handle for the group
exists. Jobs already submitted continue running.

## Completion and errors

- `WhenAll` completes after every input finishes. Results stay in input
  order and duplicate handles occupy duplicate slots. Later awaits on the
  same successful group return the same array.
- A failed `WhenAll` rethrows the first non-cancellation exception in
  input order. If all failures were cancellations, it rethrows the first
  cancellation. This ordering is specific to CSharpX. Observe the original
  handles individually to inspect every failure.
- `WhenAny` completes successfully with the first finished handle, even
  when that task failed or was canceled. If several inputs are already
  complete at registration, the first such input wins. Other jobs keep
  running. Use a [cancellation token](tasks.md) to request their cancellation.
- `Task.WhenAll()` is already complete. `Task.WhenAll<int>()` produces an
  empty `int[]`. Calling `WhenAny` with no inputs throws `ArgumentException`
  synchronously. A null input sequence throws `ArgumentNullException`.
  A null element throws `ArgumentException`. For example,
  `Task.WhenAll([null])` supplies a single null element.
- `Wait()` and `Result` are synchronous. They propagate the stored exception
  directly. This preview does not provide `AggregateException` or the
  `Task.Exception` property.

## Runtime limits

`WhenAny` checks every argument and can return a completed task immediately
when an input is ready. `WhenAll` can build results directly when all inputs
have already been observed and cached on the caller's heap. These paths skip
observer allocation and the scheduler lock. Each pending group subscribes
once per distinct pending job. For example, `WhenAll(a, a, b, a)` needs
two notifications and still returns four results in order. The snapshot
retains every input position. It takes space proportional to the array
length. The [collection threshold](tasks.md) also accounts for reserved
observer storage. Waiting with `await` in an async worker suspends that
worker's method. Group registration consumes no compute worker or extra
`CSXX_MAX_JOBS` slot. The input jobs still count toward the limit.
An unobserved group can be collected without canceling its inputs.

The nested task returned by `WhenAny` stays on its owner's heap. Ordinary
async methods still cannot receive a task handle as a parameter or return
a nested task directly. A synchronous helper can accept and return these
handles on the same heap. Inside a worker, create the child tasks locally
and await the winner there. General cross-thread handle capture, custom
awaitables and async enumerables remain outside this preview. [Async stream transfers](streams.md#asynchronous-transfers) return ordinary tasks.
