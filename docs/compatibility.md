# C# source compatibility

CSharpX (`0.34` development) follows a **subset of C# 14 source syntax**. It has its own type
checker, standard library, collector and ABI. The compiler parses `.csxx`,
specializes generic code, emits LLVM IR and links a native executable. A
`.csxxproj` describes source inputs. It cannot import .NET assemblies,
execute MSBuild targets or resolve NuGet packages.

`Encoding.UTF8.GetString(byte[])` and `GetString(byte[], int, int)` decode a copied
byte range and reject invalid buffer arguments. In this preview malformed UTF-8
throws `FormatException`. The .NET default decoder uses replacement characters.
Decoding a shared buffer reads individual bytes atomically. Synchronize writers
if the whole range must represent a single point in time.

Starting in 0.24, `Sum` on `int` or `long` throws `OverflowException`
instead of `InvalidOperationException` on arithmetic overflow. Check
[query behavior](functions.md#filtering-projection-and-integer-totals)
when migrating exception handlers. This change also applies to deferred
queries. The [generic inference guide](generic-inference.md) covers array
and list results in sequence-producing callbacks.

The [Stopwatch subset](tasks.md#measure-elapsed-time) supplies static
`GetTimestamp()` and a fixed `Frequency` of one billion ticks per second.
Portable code uses the reported frequency. The native implementation
does not provide the .NET instance API.

## What to expect when porting code

| Area | Supported behavior | Boundaries and differences |
| --- | --- | --- |
| Programs | Top-level statements or a static `Main` with optional `string[]`, positional calls, blocks, loops including `do`, switch statements and expressions, early exits | One entry point. Switch expressions need a final discard arm. Local functions are outside the subset. |
| Values | `bool`, `char`, `sbyte`, [`byte`](byte.md), `short`, `ushort`, signed `int` and `long`, [`uint` and `ulong`](numerics.md), `float`, `double`, 128-bit `decimal`, nullable value types `T?` (`Nullable<T>`), `IntPtr`/`nint`, `UIntPtr`/`nuint`, `string`, structs, vectors and rectangular `T[,]` arrays | No `object` boxing, jagged arrays or rank above two. Reference annotations do not provide nullability warnings. Struct copies preserve references in their fields. |
| Expressions | Left-to-right evaluation, short-circuit logic, `?:`, `??`, `??=`, conditional access, literal, relational and [nested or dotted property patterns](language.md#property-patterns), [pattern variables and positional records](language.md#pattern-variables-and-positional-records), `checked` and `unchecked` expressions and blocks | Integer division, remainder, indexing and null access have [catchable checks](runtime-faults.md). The default checks integer constants and wraps runtime addition, subtraction and multiplication. |
| [Scalar spans](byte-views.md) | `Span<T>`, `ReadOnlySpan<T>`, `T[].AsSpan`, checked slices, indexing, iteration, fill and overlapping copies | Elements are `bool`, `byte`, `int`, `uint`, `long`, `ulong`, `float` or `double`. No view returns, fields, capture, elements by reference or cross-suspension use. A restricted prefix before the first await is supported. |
| [Binary reads](byte-views.md#reading-a-little-endian-word) | `System.Buffers.Binary.BinaryPrimitives.ReadUInt64LittleEndian(ReadOnlySpan<byte>)` | Reads eight bytes, including unaligned input. Short spans throw `ArgumentOutOfRangeException`. Other BinaryPrimitives methods remain unsupported. |
| [Byte search and hashing](byte-views.md#searching-and-parsing-byte-spans) | Byte-span `IndexOfAnyInRange` and static `System.IO.Hashing.XxHash32.HashToUInt32` with optional signed seed | Only byte ranges. The hashing API is built into CSharpX. The corresponding .NET library is a separate package. No streaming hash state or hash stability guarantee for dictionary internals. |
| [Byte memory](byte-memory.md) | Array-backed `Memory<byte>` and `ReadOnlyMemory<byte>`, `AsMemory`, synchronous `Span` borrows and range copies | No stack backing, pinning, cross-worker capture, generic memory managers or non-byte elements. |
| [Pooled I/O](stream-memory.md) | `ArrayPool<byte>.Shared`, `MemoryPool<byte>.Shared`, `IMemoryOwner<byte>`, memory overloads on `Stream` | Closed types. Async transfers return `Task` or `Task<int>`. No `ValueTask`. Return rejects foreign or duplicate rentals and reuse waits for all roots and I/O references. |
| Stack storage | Explicit local view initialized with `stackalloc T[N]` for a concrete scalar | Constant lengths with a 16 KiB byte budget per site. A method has a 32 KiB aligned budget and at most 64 sites. No loop bodies, initializers with elements or pointer form. |
| [UTF-8 fields](utf8-parsing.md) | Integer `Parse`, `TryParse` over byte spans, decimal `Utf8Parser.TryParse` with consumed byte count, byte `IndexOf` and `SequenceEqual` | No date, format or culture arguments. Whole-field parsing rejects trailing NUL. Unsigned prefix parsing rejects signs. |
| Text | Ordinal equality, `IndexOf(string)`, `StartsWith(string)`, `EndsWith(string)` (all ordinal), [interpolation with alignment and numeric formats](language.md#text-processing), concatenation, embedded NUL, UTF-16 `Length` and substring indexes | Constant width from −32767 to 32767 in UTF-16 units. Integer formats support `G/g` and `D/d` or `X/x` with optional precision 0–99 for decimal and hex. The invariant `N/n` format groups digits and supports 0–99 fraction digits on integers, `float` and `double`. Culture selection is unavailable. UTF-8 storage excludes unpaired surrogates and slices splitting a surrogate pair. |
| Structs | Public and private fields, `readonly struct`, user-defined constructors, instance and static methods, computed properties, generic layouts, assignment and shallow `with` copies | Whole-value definite assignment. Structs do not implement interfaces or support boxing. |
| Objects | Single class inheritance, constructors, access checks, auto-properties including `get; init;`, computed `get`/`set` properties, public writable `required` members, abstract and virtual methods, interfaces | No restricted-access `init`, `SetsRequiredMembers`, interface inheritance, reflection or dynamic binding. `internal` covers the compiled source graph. |
| [Positional record classes](language.md#positional-record-classes) | Constructor, public init-only properties, `with` copies, value equality, hashing, explicit `ToString()` and [flat deconstruction](language.md#deconstruction) | [Generic records and methods](language.md#generic-records-and-members) support nested records, arrays, fields, delegating constructors and paired typed equality and hashing. Positional patterns use the record’s primary constructor order. No record inheritance, custom copy constructors or runtime type narrowing. |
| [Positional record structs](language.md#positional-record-structs) | Value copies, mutable or readonly properties, zero and positional construction, `with`, typed equality, hashing, explicit `ToString()` and deconstruction | Supports the same record members including fields, custom equality and delegating constructors. No extra auto-properties or boxing. |
| Methods | Overloads, numeric widening, `ref` and `out` parameters, [output discards](language.md#discarding-an-output) and definite assignment | The supported overload rules are in the [language guide](language.md#overloads). [Generic inference](generic-inference.md) covers constrained methods, virtual dispatch and invariant interface methods. Some contextual overloads still require explicit types. Variance applies to supported reference arguments. |
| [Enums](enums.md) | Namespace-level declarations, constants, casts, bitwise flags, `HasFlag` and formatting | Only `int` and `long` bases. No reflection. |
| [Delegates and closures](functions.md) | Method groups, named delegates, built-in delegate families, synchronous lambdas, mutable captures and multicast invocation | Value parameters only. Async lambdas are specific to `Task.Run`. Worker captures use the restricted types listed in the [task guide](tasks.md#worker-closures). Events are unsupported. |
| [LINQ](functions.md#linq-to-objects) | Deferred sequences, filtering, projection, grouping, ordering, aggregation and materialization | Includes joins, group joins and stable multi-key sorting. No custom comparers. Strings sort ordinally. List cursors take snapshots. |
| Errors | Explicit `throw`, typed `catch`, rethrow, `finally`, `Exception.StackTrace` and `Exception.ToString()` with source files, line numbers and stitched `async`/`await` call chains | An unhandled exception on the main thread exits with status 1 (`CSXX_STACK_TRACE=1` prints full stack frames on stderr). Full local-variable DWARF (Unix) and CodeView `.pdb` (Windows) symbols are emitted in Debug builds. Exception filters are outside the subset. |
| Collections | Native specializations of `List<T>`, `Dictionary<TKey, TValue>`, `HashSet<T>`, `KeyValuePair<TKey, TValue>`, [concurrent queues](concurrent-queue.md) and [bounded queues](bounded-queue.md) | Queue elements support scalars, enums, `decimal`, `T?`, `string`, immutable `readonly struct` values and deep-immutable `record` graphs. `BlockingCollection<T>` supports blocking calls, cancellation and millisecond timeouts. No general .NET collection interface family or custom comparers. |
| [Channels](channels.md) | Bounded and unbounded channels, asynchronous reads, writes, readiness and completion | Uses `Task` in place of `ValueTask`. Element types support scalars, enums, `decimal`, `T?`, `string`, immutable value types and deep-immutable `record` graphs. No channel options or asynchronous enumeration. |
| Standard utilities | `StringBuilder`, `TimeSpan`, `DateTime`, `DateTimeOffset`, `Guid`, deterministic `Regex`, `Environment` and child `Process.Run` | Culture-specific formatting and calendar tables remain outside the runtime. `Regex` uses a linear/bounded deterministic engine without catastrophic backtracking. |
| JSON | Read-only elements, scalar conversions, arrays, dictionaries and [generated contracts for positional records and their arrays](json.md) | Record contracts allow nested records and vectors with Boolean, signed 32- or 64-bit integer, double or string leaves. Fields are skipped. Computed getters are write-only on the wire. `ValueKind` is a string. Enumeration materializes arrays. No reflection binding, `Dispose` or streaming parser. |
| HTTP | GET, POST, PUT, PATCH, DELETE, HEAD and OPTIONS, binary `RawBody` and `CloseBytesAsync`, `ParseMultipart()`, URL and typed `Query` decoding, custom headers, SSE (`HttpEventStream`) and RFC 6455 WebSockets (`HttpWebSocket`) | `Start(port)` defaults to `127.0.0.1`; `Start(address, port)` binds explicit IPv4 (`0.0.0.0`) or IPv6 (`::`, `::1`). Event loop uses `kqueue` on macOS/BSD and `epoll` on Linux with up to 65,536 slots. [StartHttps](http-server.md#https) uses OpenSSL 3. HTTP/2 remains outside the built-in transport. |
| PostgreSQL | [Native libpq](postgres.md), text parameters, transactions and a bounded pool | Sequential operations per lease, synchronous calls or asynchronous libpq I/O with cancellation. No Npgsql dependency or ADO.NET provider compatibility. |
| [SQLite](sqlite.md) | File or in-memory databases, positional parameters, native commands and queries | CSharpX defines `System.Data.Sqlite`. It accepts paths, supports text and null parameters and returns materialized text results. No ADO.NET providers, ORM or asynchronous SQL commands. |
| [File operations](file-async.md) | Synchronous text and binary operations, asynchronous whole-file reads and writes, text and line appends | File workers use blocking C streams in a separate bounded pool. No encoding overloads. Cancellation cannot interrupt a system call. |
| [Streams and disposal](streams.md) | `MemoryStream`, `FileMode`, synchronous and async transfers, `using` and [`await using`](async-disposal.md) | Seekable streams only. An async operation reserves the stream. `DisposeAsync` returns `Task`. No `ValueTask`, pattern-only disposal or disposable value types. |
| [Task composition](task-composition.md) | `WhenAll`, `WhenAny`, input snapshots, repeated waits and `Task<T>` to `Task` conversion | No mutable task array covariance, spans or `AggregateException`. `WhenAll` selects one failure in input order with fault priority over cancellation. |
| Tasks | Static and instance `async Task` and `async Task<T>` methods (on immutable receivers and value types), top-level `await`, `Task.CompletedTask`, named static `Task.Run` targets and [worker closures](tasks.md#worker-closures), cooperative cancellation and explicit waits | Jobs queue on isolated heaps. `await` releases the worker while pending. Deep-immutable `record`, `T?` and `readonly struct` arguments copy cleanly across heap boundaries without shared mutable aliasing. See [tasks](tasks.md). |
| [Native interop](native-abi.md) | `IntPtr`/`UIntPtr`, `void*` and `T*` pointers with `->`, target-aware struct-by-value and `ref`/`out` C ABI lowering, `[UnmanagedCallersOnly]` C callbacks, dynamic `[DllImport("lib")]` (`dlopen`/`LoadLibraryW`), `NativeLibrary` and `Marshal` | Managed heap references cannot be passed directly to C; marshal strings and buffers with `Marshal` or unmanaged structs. Callback frames bridge GC roots automatically across re-entrancy. |
| Cross-compilation | `csxx build --target <triple>` and `csxx emit-ir --target <triple>` across Linux, macOS and Windows (`x86_64` and `aarch64`), `wasm32-unknown-unknown`, `wasm32-wasip1`, `aarch64-apple-ios` and `aarch64-linux-android` | Freestanding `wasm32` and `wasm32-wasip1` link `.wasm` modules directly without `wasi-sdk`. Cross-OS native links use `CSXX_SYSROOT` (or `--emit-obj` for sysroot-free target objects). |

## Check a program

Run `csxx check App.csxx` before building. The first diagnostic includes
the file, line, column and a CSharpX code. The following examples show how
to interpret failures.

| Input | Diagnostic | Supported approach |
| --- | --- | --- |
| `uint x = checked(uint.MaxValue + 1u);` | `CSXX2009` for a constant overflow | Use `unchecked` for intentional wrapping or validate a runtime input. |
| `Span<byte> s = stackalloc byte[n];` with runtime `n` | `CSXX2029` for unsupported stack allocation | Use a bounded constant or allocate an array. |
| `static ReadOnlySpan<byte> Leak(byte[] b) => b;` | `CSXX2028` for an escaping view | Return the array and construct a view in the caller. |
| `Func<int> f = static () => x;` | `CSXX2025` for a static capture | Use an ordinary lambda to capture the local in the same job. |
| `intArray.First<string>()` | `CSXX2026` for the inconsistent source type | Use `intArray.First()` to infer the element type. |
| `Task.Run(() => list.Count)` | `CSXX2027` for capturing a mutable list | Capture a scalar, numeric array, `T?`, or deep-immutable `record`. |
| `int[,,] grid` | `CSXX1002` for the array rank | Use a flat array with an explicit stride. |
| `JsonSerializer.Deserialize<Customer>(text)` for an ordinary class | `CSXX2023` for the contract | Use a supported positional record or check the fields on a `JsonElement` and invoke the constructor. |
| `await` in a synchronous method | `CSXX2024` for the context | Use a supported async signature or an explicit wait. |
| `static async Task Edit(int[] items)` | `CSXX2024` for the parameter | Capture the scalar array in a worker lambda. |

## Differential checks

`python3 tools/verify_compat.py` uses a separate .NET 10 SDK as an oracle.
Build the local compiler first with `cargo build --locked`. The
[fixtures](../tests/compatibility) separate matching execution, mutual
rejection and intentionally unsupported C# syntax. Each shared program
uses identical source and input. Its exit status, standard output and
standard error must agree with the expected result and with Roslyn in both
CSharpX profiles. Negative tests compare diagnostic identifiers in each
compiler's own numbering system. C#-only cases must compile with Roslyn
and fail clearly in CSharpX.

This corpus checks particular observable results. It cannot establish full
C# compatibility, equivalent scheduling, equal object layout or binary
interoperability. Roslyn and its runtime are isolated test dependencies.
Neither ships inside the CSharpX compiler or SDK.
