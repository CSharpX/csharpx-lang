# Asynchronous disposal

The CSharpX 0.17 preview supports `await using` in top-level statements,
static `async` methods and `Task.Run(async () => ...)` workers. Use a
declaration to keep a resource until the end of its enclosing block. Use a
parenthesized statement to close it sooner.

```csharp
using System;
using System.IO;

var stream = new MemoryStream();
await using (stream)
{
    await stream.WriteAsync([7, 42], 0, 2);
}
Console.WriteLine(stream.CanWrite);       // False
Console.WriteLine(stream.ToArray()[1]);   // 42
```

An expression in parentheses is evaluated once. The compiler retains the
original reference even if the variable holding it is reassigned inside
the body. A declared resource, as in `await using var file = File.OpenRead(path);`,
is read-only. Its methods can mutate the object. Assigning to the local or
passing it as `ref` or `out` is an error.

## Implement the preview contract

The source type must be a reference type implementing
[`System.IAsyncDisposable`](../stdlib/AsyncDisposable.csxx). CSharpX uses
**`Task DisposeAsync()`** for this preview. The .NET interface returns
`ValueTask`, which CSharpX does not support. Code implementing the interface
needs that signature adjusted when ported. A method named `DisposeAsync`
alone does not satisfy the contract.

Instance methods can return an existing task or start a static async helper.
Pass only [supported worker arguments](tasks.md) to that helper. The
resource stays on its owner's heap.

```csharp
using System;
using System.Threading.Tasks;

await using var report = new Report("orders");
Console.WriteLine("processing");

sealed class Report : IAsyncDisposable
{
    private string name;
    public Report(string value) { name = value; }
    public Task DisposeAsync() => Finish(name);

    private static async Task Finish(string value)
    {
        await Task.Delay(1);
        Console.WriteLine("finished " + value);
    }
}
```

This prints `processing` followed by `finished orders`. Instance methods
marked `async`, disposable value types and multiple resources in a single
declaration are outside this preview. Write one declaration per resource.

## Exit behavior

Each successful acquisition protects the rest of the scope with a
`try`/`finally`. The compiler emits a null check followed by
`await resource.DisposeAsync()` in the cleanup. The generated code uses
the same native coroutine path as an explicit `await` in a `finally`.
A pending task suspends the method and releases its worker.

- A typed null resource skips cleanup. If acquisition fails, only earlier
  resources are disposed.
- Resources unwind in reverse acquisition order. Cleanup for each resource
  finishes before the next begins, even when mixing `using` and `await using`.
- Normal completion, `return`, `break`, `continue`, exceptions and cooperative
  cancellation all run the cleanups for the scopes being exited. The return
  value is computed first and stays rooted across suspension.
- A successful cleanup preserves the pending return or exception. An
  escaping cleanup exception replaces it. Remaining outer cleanups still
  run. Cancellation of the body does not cancel cleanup automatically.

## Stream behavior under load

Await [stream operations](streams.md) before leaving the scope. An
overlapping operation can cause disposal to raise `InvalidOperationException`.
`MemoryStream` closes immediately. `FileStream` normally submits its close
to the file worker pool. If the [scheduler](tasks.md#pool-capacity-and-shutdown)
rejects that submission, stream disposal closes the file synchronously and
returns a completed task. This fallback can block the caller, ensures buffered
writes are flushed and lets close failures propagate. Other operations and
user-defined disposal methods retain their usual admission behavior.

Run `cargo test --locked --test async_disposal` from the repository to
exercise cleanup ordering, exception and cancellation handling, suspended
returns and the single-slot scheduler fallback.
