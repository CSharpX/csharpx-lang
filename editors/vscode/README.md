# CSharpX editor support

The VS Code extension and the standalone [Language Server Protocol](https://microsoft.github.io/language-server-protocol/) server share completion, hover, Go to Definition, Find References (`textDocument/references`), Cross-File Rename (`textDocument/prepareRename` & `textDocument/rename`), Signature Help, Semantic Tokens (`textDocument/semanticTokens/full`), Inlay Hints (`textDocument/inlayHint`), Quick-Fix Code Actions (`textDocument/codeAction`), and live unsaved multi-file compiler diagnostics. Both use only built-in Node.js modules. VS Code runs the engine in its extension host. Other editors can start the stdio server.

## Install the VS Code extension

For the public 0.37.0-beta.1 SDK, download the
[0.37.0 VSIX](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0.vsix)
and run `code --install-extension csharpx-0.37.0.vsix` in the download
directory. Check `csxx --version` in your terminal. The instructions below
target the 0.42 development checkout.

From the repository root, package the extension using Python 3 and install the local VSIX. On Windows, use `python` if your interpreter has that name.

```sh
python3 editors/vscode/build_vsix.py
code --install-extension target/sdk/csharpx-0.42.0.vsix
```

If you already have the VSIX, use **Extensions: Install from VSIX...** in the Command Palette and select the file. The extension ships separately from the compiler. Put `csxx` on `PATH` or configure the executable path in the extension settings.

## Try the extension from source

For development without installing the VSIX, start an Extension Development Host with the Taskbook project from the repository root.

```sh
code --new-window --extensionDevelopmentPath="$PWD/editors/vscode" "$PWD/examples/Taskbook"
```

Open `Program.csxx` with a matching CSharpX 0.42 compiler on your path. Try the following actions.

- Press **F12** on `Commands.Run` to visit the implementation in `Commands.csxx`. Follow `item.Display()` to `Book.csxx`.
- In `Journal.csxx`, trigger suggestions after `lines[i].`. The editor recognizes each array element as a string. Press **F12** on `Split` to open its declaration in `System.txt`.
- Use Signature Help inside `int.TryParse`. The second argument accepts `out int`. If you change the declaration to `out var id`, the editor still infers `int`.
- Hover over `id` in `var id = 0xFFFF_FFFF;` to see `uint`. Try `id.ToString("X8")` for format signatures and `ulong.TryParse` for `out ulong`. Completion includes `checked` and `unchecked`.
- With `using System;`, declare `byte[] data = [1, 2, 3]; ReadOnlySpan<byte> view = data;`. Try `view.Slice(1, ` for the length parameter or `view.Slice(1)[0].` for byte members. For byte views, try `view.IndexOf((byte)2)` and `view.SequenceEqual(data)`.
- Type `data.AsSpan(1, ` for a writable array slice or `Span<byte> block = stackalloc byte[16];` for a stack buffer and try `block.Slice(2).Fill(`. Use `block.Slice(0, 8).CopyTo(block.Slice(1));` to move bytes within the same buffer. Both span types offer `CopyTo` and `TryCopyTo`. Only writable spans offer `Fill` and `Clear`.
- Try `Span<int> counts = stackalloc int[16];` and `counts.Fill(42)`. Both span types and array `AsSpan` support `byte`, `bool`, `int`, `uint`, `long`, `ulong`, `float` and `double`. Memory and pool APIs still require bytes.
- For UTF-8 decimal input, try `byte[] digits = [52, 50];` and `int.TryParse(digits.AsSpan(), out int result)`. For a decimal prefix, import `System.Buffers.Text` and type `Utf8Parser.TryParse(digits, out long value, out int used)`. Signature Help covers `int`, `uint`, `long`, `ulong` and `byte`.
- In a scratch buffer, type `"a,b".Trim().Split(",")[0].` to see string members including the ordinal methods `IndexOf`, `StartsWith` and `EndsWith`. Inside `Substring(0, ` the editor selects the two-argument signature.
- Type `$"Hello, {name.Trim()}"` after declaring a string called `name`. Completion, Signature Help and **F12** work inside the expression. Double the braces to include them as text. Verbatim interpolation accepts both `$@"..."` and `@$"..."`.
- For `string[,] cells = new string[2, 3];`, trigger suggestions after `cells.` to see `Length`, `Rank` and `GetLength(int dimension)`. After `cells[0, 1].` the editor offers string members.

### Explore exceptions and file I/O

Try this in a scratch `.csxx` file. The editor can resolve the types and inherited members offline.

```csharp
using System;
using System.IO;

try
{
    Console.WriteLine(File.ReadAllText("settings.json"));
}
catch (FileNotFoundException error)
{
    Console.Error.WriteLine(error.Message);
}
catch (IOException error)
{
    Console.Error.WriteLine(error.Message);
}
```

- Type `catch (System.IO.` to see `IOException` and `FileNotFoundException`. The `using System.IO;` directive lets you use either short name. **F12** on the exception type or `File.ReadAllText` opens `IO.txt`.
- Hover over `Message` to see `string System.Exception.Message`. **F12** takes you to the inherited property in `System.txt`. The catch variable is in scope only inside its handler.
- Try `throw new FormatException(` for both constructor signatures. For a missing dictionary key, import `System.Collections.Generic` or type `catch (System.Collections.Generic.KeyNotFoundException error)`.

The suggestions in a catch clause or after `throw new` include namespaces and classes that the editor can trace to `System.Exception`. **Check Project** verifies the catch order and type relationships.

### Use pooled memory across an asynchronous read

```csharp
using System;
using System.Buffers;
using System.IO;

byte[] bytes = [1, 2, 3];
using var input = new MemoryStream(bytes);
using var owner = MemoryPool<byte>.Shared.Rent(16);
Memory<byte> target = owner.Memory.Slice(0, 16);
int count = await input.ReadAsync(target);
ReadOnlyMemory<byte> payload = target.Slice(0, count);
Console.WriteLine(payload.Length);
```

- With `using System;`, type `bytes.AsMemory(` for array range overloads.
  In a synchronous helper, try `target.Span.` and `payload.Span.` to
  compare writable and read-only access.
- Press **F12** on `Rent` to open `Buffers.txt`. The owner stays in scope
  until the read finishes. If you use `ArrayPool<byte>.Shared` directly,
  return its rental once in a `finally` block after all transfers complete.
- Use Signature Help on `ReadAsync` or `WriteAsync` to see the memory,
  cancellation token and array overloads in `IO.txt`.

### Explore byte buffers and shared queues

```csharp
using System;
using System.Collections.Concurrent;
using System.IO;

using var buffer = new MemoryStream();
buffer.WriteByte(byte.MaxValue);
var queue = new ConcurrentQueue<byte>();
queue.Enqueue(buffer.ToArray()[0]);
if (queue.TryDequeue(out var item))
    Console.WriteLine(item.ToString());
```

- Type `byte.` to find the value bounds and decimal parsing methods. Completion after `item.` uses the output type of `TryDequeue`. Press **F12** on the method to see its generic declaration in `Concurrent.txt`.
- Trigger suggestions after `buffer.` for `ToArray` and inherited stream operations. Signature Help inside `buffer.CopyTo(` shows overloads with and without a buffer size. Try `using (var input = File.OpenRead("data.bin")) { input.ReadByte(); }` to see a scoped resource.
- Use `File.ReadAllBytes` or `await File.ReadAllBytesAsync` to load a byte array. Press **F12** on a file or stream method to open `IO.txt`. The editor also resolves `Dispose` on `IDisposable` and `HttpListener`.

### Explore async stream operations and bounded collections

```csharp
using System;
using System.Collections.Concurrent;
using System.IO;

byte[] bytes = [0, 128, 255];
await using var input = new MemoryStream(bytes);
var data = new byte[3];
int count = await input.ReadAsync(data, 0, data.Length);
using var sizes = new BlockingCollection<int>(2);
sizes.TryAdd(count);
sizes.CompleteAdding();
if (sizes.TryTake(out var length))
    Console.WriteLine(length);
```

- Complete `await using` to see resources implementing `IAsyncDisposable`. In CSharpX, `DisposeAsync()` returns `Task`. Use synchronous `using` for `BlockingCollection<T>` and `HttpListener`.
- Type a comma after `data.Length` inside `ReadAsync` to see the `CancellationToken` overload. The editor offers `Result` on a pending `Task<int>` from `ReadAsync`. The `WriteAsync`, `CopyToAsync`, `FlushAsync` and `DisposeAsync` methods return plain `Task`.
- Compare Signature Help for `input.CopyToAsync(output, 65536)` and `input.CopyToAsync(output, stop.Token)` with a `CancellationTokenSource` called `stop`. The latter uses the default buffer size. Open `examples/AsyncCopy/Program.csxx` for an explicit loop over a reusable buffer.
- Type `FileMode.` inside `File.Open("copy.bin", FileMode.CreateNew)` to explore the mode enum. Press **F12** on the enum member to open `IO.txt`. The example uses `CreateNew` to avoid overwriting an existing destination.
- Press **F12** on `TryTake` to open `Concurrent.txt`. Compare `sizes.TryTake(out var value)` with `sizes.TryTake(out var value, 100, stop.Token)` in Signature Help. The first tries immediately. The second waits up to 100 ms or until cancellation. The synchronous `Add` and `Take` methods also accept a token.

### Explore positional records

```csharp
using System;

var ticket = new Ticket(7, "Draft");
var copy = ticket with { Title = "Published" };
var (id, title) = copy;
Console.WriteLine($"{id} {title}");
ticket.Deconstruct(out var originalId, out var originalTitle);
Console.WriteLine($"{originalId} {originalTitle}");

public record Ticket(int Id, string Title);
```

- Try Signature Help inside `new Ticket(`. The constructor uses the names and order from the declaration. **F12** on `copy.Title` opens the positional property. **F12** on a generated method such as `copy.Equals(ticket)` opens the record name.
- For a struct such as `struct Point { public int X, Y; }`, declare `var p = new Point();` and try `p with { X = 3, `. Completion offers the remaining field `Y`.
- Type `ticket with { ` or `new Ticket(7, "Draft") { ` to see properties available for initialization. An assigned name drops out of the list. Completion on `copy.` also includes `Equals`, `GetHashCode`, `ToString` and `Deconstruct`.
- Inside `ticket.Deconstruct(`, Signature Help shows `void Deconstruct(out int Id, out string Title)`. Every nonempty positional record supplies this instance method. A flat `var (id, title)` declaration requires at least two positions. Use `_` to discard one.
- Try `title.` and `originalTitle.` for string members. The editor infers flat `var` patterns on simple receivers and in `foreach` when one accessible instance method matches the arity and has only `out` parameters and a `void` result. It skips ambiguous overloads, nested patterns and mixed assignment targets.
- The editor recognizes `record`, `record class`, `record struct` and `readonly record struct` at file or namespace scope. It preserves ordinary identifiers such as `var record = ticket;`. In an unfinished header, complete parameters remain visible as properties. Constructor hints become available after the closing parenthesis.

Try this second example in its own scratch project.

```csharp
using System;

var start = new Stop(1, "Depot");
var finish = start with { Id = 2, Name = "Market" };
var route = new[] { start, finish };
foreach (var (id, name) in route)
    Console.WriteLine($"{id} {name}");

public readonly record struct Stop(int Id, string Name);
```

Signature Help in `new Stop(` offers both `Stop()` and `Stop(int Id, string Name)`.
Type `name.` in the loop to explore string members. **F12** on `Name` inside
the `with` expression opens the positional parameter. Removing `readonly` gives the properties
public setters. With `readonly`, the properties are init-only.

Generic records and custom members also work in unsaved files.

```csharp
var first = new Entry<string>("open", 1);
var copy = first with { Revision = 2 };
System.Console.WriteLine(copy.Label);

public readonly record struct Entry<T>(T Value, int Revision)
{
    public string Label => "revision " + this.Revision;
    public T Read() => this.Value;
}
```

Type `copy.Read().` to see string members. Signature Help on `copy.Equals(` shows
`Entry<string>` as the parameter type. **F12** on `Label` opens its getter.
Inside `first with {`, the editor offers `Value` and `Revision`. Calculated
properties have no setter. An explicit `ToString()` override has its own
navigation target.

Try a delegating constructor and a stored field in a separate file.

```csharp
var item = new Line("tea");
var copy = item with { Count = 3, Fee = 5 };
System.Console.WriteLine(copy.ToString());

public record Line(string Product, int Count)
{
    public readonly int Initial = Count;
    public int Fee;
    public Line(string product) : this(product, 1) { Fee = 2; }
}
```

Signature Help shows both overloads at `new Line(` and the positional
constructor at `: this(`. In `item with {`, completion offers `Product`,
`Count` and `Fee`. The readonly field `Initial` retains its original value.
**F12** opens the source declaration for a field or a custom `Equals`,
`GetHashCode` or `ToString` method.

The scanner accepts named types and one-dimensional arrays in positional
headers. Use explicit constructor names and type arguments for the most
accurate suggestions. Run `csxx check` to verify type names, constraints,
constructor chains and assignments.

### Explore property patterns

```csharp
var parcel = new Parcel(1, new Address("local"));
if (parcel is { Id: > 0, ShipTo: { Zone: "local" } })
    System.Console.WriteLine("Local delivery");

public record Parcel(int Id, Address? ShipTo);
public record Address(string Zone);
```

Request completion after `parcel is {` to see the accessible instance fields
and properties. Try `parcel is not { ShipTo.` or `parcel is { ShipTo: {` to
find `Zone` through the nullable address. Hover and **F12** use the member's
declaration. These suggestions cover untyped `is` and `is not` patterns on
receivers the editor can infer. Switch arms and typed patterns are outside
this lookup.

### Find required members

```csharp
var item = new Item { Id = 7, Title = "Draft" };

public class Item
{
    public required int Id;
    public required string Title { get; init; }
}
```

Type `new Item { Id = 7, ` to see the remaining property. The completion
detail and hover retain `required` for public writable fields and public
auto-properties with `init` or `set`. Inherited required members also need
an initializer. The compiler checks whether the initializer is complete.

### Explore enums, delegates and LINQ

- Complete `Access.` to see the constants declared in an enum. On an enum value, try `ToString()` and `HasFlag(...)`. Use **F12** on a constant to reach its declaration.
- Declare `Func<string, int> length = text => text.Length;` with `using System;`. Signature Help works for `length(` and `length.Invoke(`. A custom delegate uses the parameter names from its declaration.
- With `using System.Linq;`, try `args.Where(s => s.Length > 0).Select(s => s.Trim()).First().`. Completion follows simple selectors and supplies members on the range variable in `from s in args where s.Length > 0 select s`. **F12** on a LINQ method opens `Functional.txt`.

Lambda and query completions use the active buffer and known signatures. Complex expressions, nested scopes and incomplete block bodies may need explicit parameter types. Run `csxx check` for authoritative diagnostics.

### Explore JSON and tasks

Save this example as `Program.csxx` in an empty folder. It reads JSON on a worker and prints `7`. You can explore the declarations offline.

```csharp
using System.Text.Json;
using System.Threading.Tasks;

class Worker
{
    public static JsonElement Read() => JsonElement.Parse("{\"count\":7}");
}

class Program
{
    static async Task Main()
    {
        var job = Task.Run(Worker.Read);
        var data = await job;
        System.Console.WriteLine(data["count"].GetInt32());
    }
}
```

- Inside `Task.Run(Worker.Read)`, press **F12** on `Read` to visit the method or on `Run` to open `Tasks.txt`. The `Action` and `Func<TResult>` labels in Signature Help describe the expected method shape. Pass a parameterless static method by name or try `Task.Run(static () => Worker.Read())`. Worker lambdas support expressions, blocks and `async` bodies. Try `Task.Run(() => Interlocked.Increment(ref count))` with a local `int count = 0;` and `using System.Threading;`. Run **Check Project** to validate cross-thread captures.
- With `using System.Threading;`, complete `source.Token.` on a `CancellationTokenSource` to inspect the cancellation APIs. Only the source has `Cancel()`.
- Trigger suggestions after `job.` to see `IsCompleted`, `Result` and `Wait`. The editor infers `Task<JsonElement>` from the return type of `Read`. A plain `Task`, such as `Task.Delay(1)`, has no `Result`.
- Press **F12** on the opening bracket of `data["count"]` to see the string indexer in `Json.txt`. Try `data.TryGetProperty("count", out var field)` in an `if` statement. Inside the branch, `field.` offers the members of `JsonElement`.
- In a scratch buffer with `using System.Text.Json;`, type `JsonSerializer.Deserialize<string[]>("[\"x\"]")[0].` to see string members. The declaration in `Json.txt` lists the supported result types. The compiler checks those constraints when you save.

The public beta runs work on native threads. A pending `await` suspends the method and releases its worker. `Wait()` and `Result` wait synchronously. Use **Check Project** to verify argument and result types before running the example.

In `examples/Async/Program.csxx`, press **F12** on `Batch.SumAsync` to find the `async Task<long>` method that reads each batch.

### Explore JSON records

In `examples/Json/Program.csxx`, trigger Signature Help inside
`JsonSerializer.Serialize(report)` to see `string Serialize(TaskReport value)`.
Press **F12** on `Serialize` to open the record declaration.

```csharp
using System;
using System.Text.Json;

var report = new TaskReport("CSharpX", 2, 3);
string wire = JsonSerializer.Serialize(report);
var copy = JsonSerializer.Deserialize<TaskReport>(wire);
var element = JsonSerializer.SerializeToElement(copy);
Console.WriteLine(element.GetProperty("project").GetString());
Console.WriteLine(copy == report);

record TaskReport(string project, int completed, int total);
```

This prints `CSharpX` and `True`. Try `JsonSerializer.Deserialize<` for
supported types or `copy.` for the original member names. Completion follows
nested positional records, record structs and one-dimensional arrays.
Supported JSON leaves are `bool`, `int`, `long`, `double`, `string` and
`string?`. Public computed getters participate in serialization. Stored
fields stay outside the JSON contract. Serializer options are unsupported.

### Compose file tasks

In a new project, try the following program in a scratch directory. It
creates or replaces two small files. Either read may finish first. The
second output line is always `hello world`.

```csharp
using System;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

var source = new CancellationTokenSource();
await Task.WhenAll(
    File.WriteAllTextAsync("left.txt", "hello", source.Token),
    File.WriteAllTextAsync("right.txt", "world", source.Token));

var left = File.ReadAllTextAsync("left.txt", source.Token);
var right = File.ReadAllTextAsync("right.txt", source.Token);
var first = await Task.WhenAny(left, right);
Console.WriteLine(await first);
var words = await Task.WhenAll(left, right);
Console.WriteLine(string.Join(" ", words));
```

- Trigger Signature Help after `Task.WhenAll(` or `Task.WhenAny(` to see the
  generic and plain task forms. Pass individual handles, a vector or a
  sequence. While entering separate handles, the editor keeps the active
  parameter on `params`.
- The first `await` on `WhenAny` yields the winning task. Type `first.` to
  see `IsCompleted`, `Result` and `Wait`. Hover over `words` to see the
  inferred `string[]`. Trigger suggestions after `words[0].` to see string
  members.
- Press **F12** on `WhenAll` to open `Tasks.txt` or on `ReadAllTextAsync`
  to open `IO.txt`. Each asynchronous read, write and append operation
  has overloads with and without a cancellation token. Use the `AllText`
  methods for a string and the `AllLines` methods for a string array.

### Explore HTTP and database APIs

The extension bundles declarations for `System.Net`, `System.Net.Http` and `System.Text.Encoding` in `Http.txt`. Exploring them in the editor sends no requests.

- After `var reply = await client.PostAsync(url, payload);`, type `reply.` to see response members. The editor also follows `GetAsync` and `SendAsync` through `await` or `Result`.
- With `using System.Net;`, type `var listener = new HttpListener();` and trigger suggestions after `listener.GetContext().Request.` to explore request fields. Signature Help distinguishes `listener.Close()` from `context.Response.Close(string body)`.
- In `examples/OrdersApi/Program.csxx`, use Signature Help on `listener.StartHttps`
  to compare the two overloads. In `examples/CSharpX.Routing/Router.csxx`, press
  **F12** on `JwtBearer` to inspect `Authenticate`, `JwtIdentity` and `HttpRateLimit`.
- In `examples/OrdersApi/Orders.csxx`, press **F12** on `db.QueryAsync` to open
  `Postgres.txt`. Complete `tx.` after `await using var tx = await db.BeginTransactionAsync(token);`
  to explore asynchronous commit and rollback.
- In `examples/CapacityApi/Program.csxx`, complete `listener.MaxBufferedBytes`
  and `listener.ListenBacklog` before `Start`. Both have type `int`.
- Open `examples/StoreApi/Program.csxx` and inspect `listener.MaxConnections`,
  `KeepAlive` and the other connection settings. Open `examples/NotesClient/Program.csxx`
  to try completions for `PutAsync` and `DeleteAsync`.
- With `using System.Data.Sqlite;`, type `var db = new SqliteConnection(":memory:");`
  and complete `db.`. Press **F12** on `Query` to inspect both overloads in `Sqlite.txt`.
- In `examples/ConcurrentApi/Program.csxx`, use Signature Help on `server.GetContextAsync()`. Complete `(await server.GetContextAsync()).Response.` to see `CloseAsync` and `AddHeader`.
- With `using System.Threading.Channels;`, type `var messages = Channel.CreateBounded<string>(4);` and complete `messages.Reader.` or `messages.Writer.`. Press **F12** on `WriteAsync` to inspect the overloads in `Tasks.txt`.
- In `examples/Http/Program.csxx`, press **F12** on `HttpMethod.Post`, `Encoding.UTF8` or `client.SendAsync` to open its declaration. Use Signature Help inside `StringContent` to compare the three constructors.
- In `examples/Taskbook/Commands.csxx`, find `client.Post(text, payload)`. The `post` command sends task counts as JSON when you run it with a URL. Trigger suggestions after `response.` to see the status, body and success check.

### Explore other examples

Open `examples/Payments/Program.csxx` to explore inheritance and exceptions.

- Trigger Signature Help inside `methods.TryGetValue("wallet", out var method)`. The dictionary value type determines that `method` has type `PaymentMethod`.
- Press **F12** on `Charge` to open the declaration in `Methods.csxx`. Its signature shows which arguments use `ref` and `out`.
- Inside `Wallet.Describe`, press **F12** on `base.Describe()` to find the virtual method in `PaymentMethod`. Suggestions for `override` include inherited virtual and abstract methods that can still be overridden.
- Follow `ex.Message` in the catch block to the bundled declaration of `System.Exception.Message` in `System.txt`.

Open `examples/Collections/Program.csxx` to explore the standard collections.

- Trigger suggestions after `orders.` to see methods specialized for `List<string>`.
- Trigger parameter hints inside `counts.TryAdd(order, 0)`. The first argument is a string key and the second is an integer value. Typing `(`, `,` or `[` requests Signature Help automatically.
- Press **F12** on each call to `Report.Print` to navigate to its matching overload.
- Press **F12** on `TryAdd` or the opening bracket of `counts[order]` to see the bundled API declarations in `Collections.txt`.

The collection reference covers `List<T>`, `Dictionary<TKey, TValue>` and `KeyValuePair<TKey, TValue>` from `System.Collections.Generic`. It works offline, including in Restricted Mode. Dictionary indexing yields a value. Iterating over the dictionary yields entries with read-only `Key` and `Value` properties.

```csharp
using System;
using System.Collections.Generic;

var counts = new Dictionary<string, int> { ["tea"] = 3 };
foreach (var (name, count) in counts)
{
    Console.WriteLine($"{name.Trim()} = {count}");
}
var pair = new KeyValuePair<string, int>("tea", counts["tea"]);
var (key, quantity) = pair;
pair.Deconstruct(out var label, out var total);
Console.WriteLine(key == label && quantity == total);
```

Try `name.` inside the loop or `key.` after the declaration for string
members. Signature Help inside `pair.Deconstruct(` shows
`void Deconstruct(out string key, out int value)`. Press **F12** on
`Deconstruct` to open the generic declaration in `Collections.txt`.
Replace an unused position with `_` to discard it. The editor also follows
simple pair arrays such as `var rows = new[] { pair };` when completing
`var (_, count) = rows[0];`. Use an explicit array type for complex initializers.

Open `examples/Objects/Program.csxx` to try navigation across a project reference.

- Trigger suggestions after `box.` to see the `Value` property and the `Read()` method. Both have the type `Counter` because the variable holds a `Box<Counter>`.
- Press **F12** on `Add` in `box.Read().Add(3)` to open the method in the referenced `Store/Counter.csxx` file.
- Press **F12** on `Box` in `new Box<Counter>(counter)` to open its constructor. On a type annotation, the same command opens the class declaration.
- Inside the constructor, compare the targets of `this.Value` and the `value` parameter.
- In the loop, **F12** on `line.Describe()` opens the method signature in `IDescription`. The same action on `box.Value.Describe()` opens the implementation in `Counter`.

The `examples/Catalog` project also demonstrates generic struct fields. Place the cursor after `item.` inside the loop to see `Key` as a string and `Value` as an integer.

Use the Command Palette to select **CSharpX: Check Project** or **CSharpX: Run Project**. Each command saves the active file first. Save other modified files before checking the entire project.

The extension highlights positional record properties in `.csxx` and delegates other syntax to VS Code's built-in C# grammar. A file association that selects C# uses the built-in grammar directly. Project files use XML highlighting. The compiler provides the build and diagnostic commands. A prebuilt `csxx` requires no Cargo installation. Native builds require Clang and the system linker.

| Setting | Default | Purpose |
| --- | --- | --- |
| `csharpx.compilerPath` | `csxx` | Executable on PATH or a path to a local compiler. For a workspace-local copy, use `${workspaceFolder}/.tools/csxx`. |
| `csharpx.checkOnSave` | `true` | Check saved files on open and save, and query project declarations on demand. Set to `false` to disable all automatic compiler calls. |
| `csharpx.runArguments` | `[]` | An array of individual arguments passed after `--`. Arguments with spaces stay intact. |

The extension searches for the nearest `.csxxproj` up to the workspace root. Without a manifest it passes the active source file to the compiler. If several manifests share a directory, open one explicitly. The working directory is the folder containing the selected file or manifest.

In [Restricted Mode](https://code.visualstudio.com/docs/editing/workspaces/workspace-trust), highlighting, local completions and local definition lookup remain available. Project symbols, compiler checks and execution require workspace trust. Only **Run Project** launches the user's program.

## Standalone language server

Use Node.js 18 or newer. Configure your editor to launch the following command from the repository root, or provide an absolute path to `server.js`.

```sh
node editors/vscode/server.js
```

The server speaks JSON-RPC over standard input and output with LSP `Content-Length` framing. It accepts full text or incremental UTF-16 range edits, `textDocument/completion`, `textDocument/definition`, `textDocument/hover`, `textDocument/signatureHelp`, `textDocument/references`, `textDocument/prepareRename`, `textDocument/rename`, `textDocument/semanticTokens/full`, `textDocument/inlayHint`, `textDocument/codeAction`, and open, save and close notifications. The optional `initializationOptions` object accepts `compilerPath` and `checkOnSave`. Pass an absolute path or command name directly. Standalone clients choose their own trust policy. Set `checkOnSave` to `false` to disable compiler execution.

Send a strictly increasing version on each `didChange`. Within one notification, ranges apply in sequence to the edited text. The server ignores old or duplicate versions. It reports the current version on diagnostics for open documents. A client can cancel a pending lookup with `$/cancelRequest`. A cancelled request returns error `-32800` and a superseded request returns `-32801`. Retry the latter at the current cursor position.

## What updates as you type

Both adapters use `csxx symbols` to find declarations in saved sibling files and local `ProjectReference` dependencies. They recognize namespace imports, generic types, interfaces, constructors, fields, auto-properties and methods. A class name offers static members. An object offers members based on its declared type, including inherited members. The editor filters private and protected members by the surrounding class and receiver.

- A document version owns its text, line starts and last cursor scan. Repeated requests reuse the declarations and type index. An edit replaces the text snapshot. Top-level statements with no local type declarations can reuse the project index across edits. The editor resolves imports and infers local types for each request.
- Requests in the same project share one symbol query per compiler. Workspace boundaries apply to project discovery. If the compiler returned a declaration from an open sibling, its unsaved declarations replace the saved ones for completion and navigation. A new file, an empty file or a file that failed to parse may need a save before other files see its first declaration.
- A save or watched source or manifest change clears the shared project cache. VS Code watches the workspace. Standalone clients can send `workspace/didChangeWatchedFiles` or `workspace/didRenameFiles`. External changes and renames also refresh previously enabled checks for saved files. Discovery and query results expire after five seconds even when there is no watcher. Each cache holds at most 64 entries. Invalidation is conservative across projects because references can cross workspace roots.
- Live unsaved diagnostics overlay dirty open buffers into an isolated temporary workspace and remap compiler file locations back to the live editor URIs after a short debounce (`csharpx.checkOnChange`, enabled by default), so multi-file type errors and fixes update as you type without requiring a disk save first.
- Semantic **Find All References** (**Shift+F12**) and **Rename Symbol** (**F2**) resolve types, constructors, methods, fields, properties, parameters, and scoped locals across all project files while respecting comments, string literals, and lexical shadowing.
- Full **Semantic Tokens** (`textDocument/semanticTokens/full`), **Inlay Hints** (`textDocument/inlayHint`) for inferred `var` types and non-obvious call arguments, and **Quick-Fix Code Actions** (`textDocument/codeAction`) for missing `using` directives, undisposed `[MustDispose]` resources (`CSXX2034`), and non-exhaustive `switch` expressions (`CSXX2036`) work offline and across project symbols. Bundled BCL metadata covers `Option<T>`, `Result<T, TError>`, `ValueTask`, `ValueTask<T>`, `IAsyncEnumerable<T>`, `Vector128<T>`, `Vector256<T>`, `Sse2`, `Avx2`, `AdvSimd`, `NativeArena`, `ImmutableArray<T>`, `Volatile`, `InlineArrayAttribute`, `MustDisposeAttribute`, `LinkerSectionAttribute`, `PanicHandlerAttribute`, `FuzzTargetAttribute`, and `JsonSerializableAttribute`.

The active buffer is scanned locally so edits affect suggestions immediately, even when a statement is incomplete or the compiler is unavailable. Local type inference covers parameters, `this`, `base`, catch variables, `out var`, constructors, simple calls, member chains, collection indexers and iteration. Signature Help ranks overloads by argument count and simple argument types. Conversions, complex expressions and ambiguous names may yield incomplete or incorrect suggestions.

## Verification

Run the dependency-free tests from the repository root.

```sh
node --test editors/vscode/test/editor.test.js
```

The tests cover strings, bytes, streams, using statements, concurrent queues, integer parsing, JSON, HTTP, task groups, asynchronous files, collection declarations, exception types, hover, signature help, overloads, completion, definitions, member visibility, workspace boundaries, command arguments, workspace trust, UTF-8 framing, UTF-16 source locations and LSP shutdown. The stdio test uses a temporary stand-in for the compiler. Set `CSXX_TEST_COMPILER` to the path of a built `csxx` executable to also check cross-file exception, async and JSON symbols and the AsyncCopy, Taskbook, Payments, Collections, Catalog and Objects examples with the live compiler.

### Measure response times

Use a release compiler for measurements. For Windows, set the environment variable to the path of `csxx.exe` in your shell.

```sh
cargo build --release --locked
CSXX_TEST_COMPILER=target/release/csxx node editors/vscode/test/latency.js --samples 100
```

The script creates a temporary 50-file project and a fresh build cache. It starts the stdio server, checks a method in another file, edits its name one prefix at a time, then alternates a type error with a fix. It verifies every answer. Each edit in the benchmark sends full text so the same input works with the 0.24 server. The test suite separately checks ranged edits, CRLF, UTF-16, unsaved siblings, stale responses and cancellation.

The JSON report separates server startup through the first successful check, the first completion, repeated completion at a fixed cursor, edit through completion, and edit through saved compiler diagnostics. The last two diagnostic series include the disk write, process launch and IPC. For a fix, the timer waits for the compiler result even if editing already cleared an obsolete error. All repeated series include raw milliseconds, P50 and P95 by nearest rank. The test measures protocol responses outside the VS Code UI.

To isolate editor changes, set `CSXX_TEST_SERVER` to another checkout's `editors/vscode/server.js` and keep the compiler, Node version, machine and sample count fixed. Compare cold results separately. Short CI runs check answers without enforcing latency thresholds on shared hosts.

[MIT license](https://github.com/CSharpX/csharpx-lang/blob/main/LICENSE)
