# CSharpX language and compiler design

This document describes the 0.36 public beta build and the decisions that guide its development. For build instructions and examples, see the [getting-started guide](../README.md) and the [documentation index](README.md).

## Goals and scope

CSharpX uses the spelling, operators, statements and class declarations of [C# 14](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-versioning). Source files use the `.csxx` extension. Project settings live in `.csxxproj`. The compiler accepts a subset of regular C# source files. We evaluate syntax, program behavior and library compatibility separately.

The Rust compiler produces native executables without the .NET SDK, CLR, CIL, a JIT or a background service. Generated programs link the bundled C runtime and use host services for memory, files and console I/O. A single build produces a host executable and leaves the LLVM IR available for inspection.

## Compilation pipeline

```mermaid
flowchart TD
  P[".csxxproj"] --> F["Discover .csxx files"]
  F --> T["Parse with Tree-sitter C#"]
  T --> A["AST with source locations"]
  A --> N["Resolve namespaces and imports"]
  N --> C["Convert closures and lower query expressions"]
  C --> G["Infer and specialize generic types and methods"]
  G --> H["Resolve names and type-check"]
  H --> I["Typed HIR"]
  I --> P1["Optimize split views, guarded bounds and small-call inlining"]
  P1 -. "Optional: csxx prove / --prove" .-> V["Verify contracts with Z3, Lean 4, LLVM IR and closed ELF checks"]
  P1 --> L["LLVM IR with call-graph attributes and inline fast paths"]
  L --> O["Optimize and generate machine code with Clang and LLVM"]
  R["Embedded runtime and optional C sources"] --> B
  O --> B["Link the native executable"]
```

1. The [project loader](../src/project.rs) reads a limited XML schema and sorts source paths for deterministic processing. Passing a single source file bypasses project discovery. Project files cannot execute scripts.
2. The [parser](../src/parser.rs) uses the Rust bindings for [tree-sitter-c-sharp](https://github.com/tree-sitter/tree-sitter-c-sharp). It rejects missing tokens, error recovery nodes, invalid uses of reserved words and unsupported constructs. It builds an [abstract syntax tree](../src/ast.rs) with file, line and column information. Nesting deeper than 128 levels produces a diagnostic. For ambiguous expressions such as `(x) + y * z`, the parser can reparse the input in memory up to twice while preserving byte offsets. This keeps operator precedence intact when the grammar initially interprets a parenthesized identifier as a cast.
3. [Semantic analysis](../src/sema.rs) works with [generic specialization](../src/generics.rs) to resolve method type arguments from checked expressions. It collects type and method signatures across all files before binding parameters, locals and calls. It checks entry points, visibility, override signatures, types, scope and return paths. The [definite assignment pass](../src/sema/flow.rs) intersects assigned slots at reachable control-flow joins. A normal call assigns its `out` arguments after the last argument has been evaluated. The [typed high-level intermediate representation (HIR)](../src/hir.rs) assigns function indices and local slots within each build. It represents widening conversions, assignments, side effects and control flow explicitly. `csxx check` stops here.
4. [HIR optimization and optional verification](../src/hir/bounds.rs) run before IR emission. The [split-view pass](../src/split_views.rs) rewrites non-escaping single-delimiter `Split` locals into borrowed byte-boundary tables. In Release builds without `--prove`, [bounds and inlining analysis](../src/hir/bounds.rs) identifies non-escaping helper and span-scanner calls and proves guarded vector, span, list, and dictionary accesses over scalar, struct, and reference elements ([0.32 codegen](codegen32.md), [0.33 codegen](codegen33.md)). When `csxx prove` or `--prove` is requested, the [verification subsystem](../src/proof/mod.rs) encodes annotated scalar methods for Z3 and optionally emits and checks Lean 4.24.0 certificates, LLVM IR call obligations, and closed Linux x86-64 ELF instruction sequences ([proof guide](proofs.md)).
5. The [code generator](../src/llvm.rs) emits [LLVM IR](https://llvm.org/docs/LangRef.html) directly. It allocates mutable locals in the entry block so LLVM can promote them to static single assignment (SSA) values. Branches and `phi` nodes implement short-circuit evaluation. Loop conditions, updates and exits use separate control-flow targets. Call-graph effect summaries attach `nounwind`, `readonly` and parameter attributes where sound, and inline hot 1–9 digit UTF-8 integer parsers directly in IR. `csxx emit-ir` prints the resulting text.
6. The [build driver](../src/tools.rs) invokes [Clang](https://clang.llvm.org/docs/CommandGuide/clang.html) with `-x ir` for generated code and `-x c` for the [embedded runtime](../runtime/csxx.c) and any explicit native sources. It uses `-O0` by default and `-O2` for `--release`. When a Release project has no `NativeCompile` sources, macOS uses `-Wl,-dead_strip` and Linux uses `-ffunction-sections -fdata-sections -Wl,--gc-sections` to discard unreachable runtime code. Debug builds, Windows targets and projects with linked C sources keep their previous linker settings. The driver stages the executable in a temporary directory and replaces the previous binary only after linking succeeds. The generated `.ll` file is a build artifact. The executable runs independently of it.

An [incremental build](incremental-builds.md) can reuse unbound trees,
typed methods, whole-program IR and compiled objects. Every command still
discovers files and validates dependencies. A change to the order or shape
of declarations invalidates typed bodies because calls refer to numeric
symbol indices. The linker runs again whenever its inputs cannot be verified.

## Implementation choices

| Approach | Strength | Decision |
| --- | --- | --- |
| Rust, Tree-sitter and LLVM | Reuse an existing grammar and optimizer while controlling types, data layout, calling conventions and diagnostics | Adopted. CSharpX implements name binding, language semantics and runtime behavior. |
| C++ and the LLVM C++ API | Full access to LLVM internals and custom optimization passes | Textual IR keeps the prototype inspectable and limits coupling to a particular LLVM build. |
| [Inkwell](https://github.com/TheDan64/inkwell) or `llvm-sys` | Construct and verify LLVM modules inside the Rust process | Measure process startup and serialization costs first. If they become a bottleneck, the emitter can change while retaining the HIR. |
| [Roslyn](https://learn.microsoft.com/en-us/dotnet/csharp/roslyn-sdk/compiler-api-model) | Mature C# binding, overload resolution, diagnostics and editor services | Useful as a reference for compatibility tests. The production toolchain stays independent of .NET. |
| [.NET Native AOT](https://learn.microsoft.com/en-us/dotnet/core/deploying/native-aot/) and [bflat](https://github.com/bflattened/bflat) | Native deployment with access to the .NET ecosystem | Both compile through IL. The CSharpX pipeline goes directly from typed HIR to LLVM IR. |
| [Unity Burst](https://docs.unity3d.com/Packages/com.unity.burst@1.8/manual/index.html) | LLVM optimization for a constrained C# subset | Its approach to limiting and measuring hot code is useful. The compiler has no Unity dependency or IL stage. |
| Transpilation to Rust or C | Prototype features with existing compilers | Aliasing, evaluation order and overflow still require explicit handling. Direct IR emission gives CSharpX control over behavior and diagnostics. |
| [Cranelift](https://cranelift.dev/) | Fast code generation for development builds | Revisit a second backend if incremental build measurements justify the maintenance cost. |

## Language and ABI

The [language guide](language.md) describes syntax, evaluation order, the standard library, project references and current subset limitations. The implementation uses the following internal representations.

| Value | LLVM representation | Invariant |
| --- | --- | --- |
| `bool` | `i1` | C runtime flags use `i32` at the call boundary |
| [`byte`](byte.md) | `i8` | Unsigned extension and a one-byte array stride |
| `int`, `long` | `i32`, `i64` | Signed arithmetic with explicit checks before integer division and remainder |
| [`uint`, `ulong`](numerics.md) | `i32`, `i64` | Zero extension, unsigned comparisons, division, remainder and checked arithmetic intrinsics |
| [Byte memory](byte-memory.md) | Ordinary inline struct | Traced byte array, start and count. No native address in the continuation. A transfer retains its backing array independently of the caller. |
| [Scalar spans](byte-views.md) | `%csxx.span` | Traced array owner or null, 32-bit element start and count, untraced 64-bit address across eight scalar types. Slices share the stable address. Stack storage is confined to a synchronous frame. |
| `float`, `double` | `float`, `double` | No fast-math assumptions |
| `string` | `ptr` | Object header, two 32-bit lengths and immutable UTF-8 bytes |
| Arrays | `ptr` | Reference identity, checked indexing, zero-filled elements with target-dependent stride |
| Classes | `ptr` | Managed header, tracing layout, concrete class tag and zero-initialized fields |
| Interfaces | `ptr` | The original object pointer, with dispatch based on its concrete class tag |
| Structs | Named aggregates | Value copies, fields in declaration order, target padding |
| `ref` and `out` | `ptr` | Address of caller storage, valid through the call |
| Local pointers | `ptr` | Non-escaping address of mutable scalar storage in an unsafe block |

[Switch and pattern lowering](../src/parser/choices.rs) binds the input to a private slot and compiles ordered guards as short-circuit checks. Repeated paths use a lazy cache of rooted values scoped to the match. A failed `when` guard can suspend or modify the object. A later arm reuses a field already examined but reads a previously untested path on demand. The [branch emitter](../src/llvm/choices.rs) evaluates one alternative, restores the incoming temporary root set at each edge and merges the result using a typed `phi`. A `do` loop sends `continue` to the test. Its definite assignment pass joins breaks with the false edge after the first iteration.

Rectangular arrays retain both dimensions even when the flattened count is zero. The runtime validates the product in 64 bits and each coordinate separately. The row-major data area uses the same element tracing map as a vector.

The emitter asks LLVM for the target stride of array elements. The runtime checks this stride and the index before returning a slot. Compound assignments evaluate a slot address once, then load, compute and store. Strings use byte counts for I/O and UTF-16 code unit counts for `Length`. Repeated use of a literal shares one read-only object. Each native thread uses a private nonmoving mark-and-sweep heap for dynamic strings, arrays, task handles and class instances.

[Object creation](../src/llvm/objects.rs) evaluates arguments in order, allocates a zero-filled instance, passes the receiver to its constructor and applies any object initializer. The receiver occupies the first parameter slot of every instance method. The emitter retains the receiver and any live arguments across calls that may collect. Auto-properties use field storage. The [checker](../src/sema/objects.rs) enforces access and assignment rules before emission.

[Hierarchy binding](../src/sema/hierarchy.rs) places inherited fields before fields introduced by the subclass. Base methods and the collector agree on the offsets of the inherited fields. The compiler sees the full set of implementations at build time. It generates one [dispatcher](../src/sema/interfaces.rs) per interface or virtual method slot. Overrides share the original slot. A `base` call bypasses dispatch. Each checks concrete type tags in declaration order and calls the corresponding instance method. Distinct classes and generic specializations have distinct tags even when their layouts are identical. Converting to a base class or interface preserves the object pointer and requires no allocation. The unoptimized dispatch sequence is linear in the number of implementations. These tags are private to a build.

[Collection analysis](../src/llvm/gc.rs) propagates allocation and collection effects through the call graph, including recursive calls. The emitter adds a safepoint at the head of each potentially allocating loop. Pure numeric loops avoid the poll. Across a call that can collect, an explicit stack frame holds live managed operands and reference-bearing local slots, including references inside structs. For objects and arrays of structs the emitter records reference offsets computed from LLVM's target layout. The runtime walks the resulting graph iteratively, which handles deep cycles without recursive native calls.

A [by-reference argument](../src/sema/references.rs) can point into an object or array. The emitter keeps the original owner alive even if a later argument replaces the caller's last reference to that owner. The collector reads the current contents of managed reference parameters at safepoints. Managed local slots start zeroed so an `out` destination is safe to trace before the first assignment.

[Explicit exceptions](../src/llvm/exceptions.rs) use a thread-local pending object pointer. The compiler propagates the ability to throw through the call graph. Callers check this pointer after a potentially throwing call before using its result. A typed handler compares concrete class tags, saves the original object for rethrow and clears the pending pointer. Each `finally` block has a shared entry and resumes the appropriate continuation. A saved return value or exception stays reachable during cleanup. An exception escaping a worker is saved for its waiter. Unhandled exceptions on the main thread terminate at the native entry point. The [fault emitter](../src/llvm/faults.rs) routes selected [native faults](runtime-faults.md) through the same handlers. Native array operations signal failure with a null result so successful accesses skip the pending-pointer load. A caught fault can allocate even if the successful loop body would never allocate. The analysis marks those loops for collection.

The initial allocation threshold is 1 MiB. Each subsequent threshold adds the larger of 1 MiB and the surviving byte count. Optional [per-heap pause feedback and task-transferred scalar array reuse](gc-pause.md) can adjust collection budgets or hand off single-owner byte and scalar buffers without copying when explicitly enabled. Set `CSXX_GC_STATS=1` to print counts and managed bytes to standard error at exit. These values exclude allocator overhead and other process memory. Set `CSXX_GC_STRESS=1` to request a collection after every allocation for testing. Collection still runs at safepoints. Long stretches without an allocating loop can retain memory.

The entry wrapper converts host arguments to a CSharpX string array. Windows uses wide-character argument and file APIs and distinguishes console handles from redirected byte streams. Static C calls use the host ABI and a restricted set of numeric types. The internal layout and function numbering can change between builds. CSharpX source projects rebuild together.

Debug builds on macOS and Linux attach DWARF line tables to the IR. A statement carries its original source line through HIR lowering, including in generic specializations. The generated test harness and dispatchers have no source locations. Release builds and `emit-ir` omit debug paths.

Compiler diagnostics in the `CSXX1xxx` range cover unsupported syntax and parse errors. The `CSXX2xxx` range covers names, storage, types and control flow. The driver reports manifest and toolchain errors separately.

## JSON

The [native scanner](../runtime/json.c) validates a complete UTF-8 value and counts tokens in a first pass. A second pass builds a managed integer array. Each record carries a kind, source byte range, next-sibling offset and child count. The [library](../stdlib/Json.csxx) implements read-only views, checked conversions and serialization. The compiler resolves supported `Deserialize<T>` calls to concrete methods during generic expansion. Unsupported contracts are compile-time errors. The [JSON guide](json.md) defines the public subset.

## Async calls and heap ownership

The [type checker](../src/sema/tasks.rs) checks the body of `async Task<T>` as returning `T` while callers receive an opaque task handle. The [LLVM backend](../src/llvm/tasks.rs) generates a launcher and worker entry per target. The launcher evaluates arguments once and passes 64-bit slots plus string, cancellation and shared capture masks to the [native task runtime](../runtime/tasks.c). The runtime copies string bytes before starting the worker. Its initial GC parent frame is null.

The [coroutine emitter](../src/llvm/coroutines.rs) marks methods containing `await` or a library timer for LLVM coroutine splitting. A heap frame retains live values and GC roots across a suspension. The running job records its dependency or deadline before yielding. After the native invocation returns, the scheduler checks completion again under the queue lock. It attaches the waiter to a pending child, adds a timer to a min-heap or queues an already-ready continuation. The executable boundary waits and resumes the entry frame on the initial thread.

Each worker launch adds a 64 KiB charge plus its copied argument size to a private pressure counter. A parked `ReadAsync()` on a `Channel<string>` also charges 64 KiB to the reader's heap because a writer can later copy a string into a detached result graph. Immediate reads allocate directly on the reader's heap. Publishing a result graph of at least 64 KiB advances a process-wide generation, including when a writer completes a parked read on another thread.

A parked `WaitToReadAsync()` or `WaitToWriteAsync()` adds the size of its native waiter and job to the same counter. This lets the next GC poll unlink abandoned readiness watches even when a large live heap would otherwise delay collection beyond the channel's waiter limit. Dropping a read or write task still leaves its transfer active.

The launch that reaches 1 MiB of charges or observes a changed generation requests collection at a safepoint. A collection resets this pressure and records the observed generation. This bounds small launch batches at 16 between requests for a poll. It does not cap memory held by live tasks or queued payloads. Stress mode and normal heap thresholds still trigger independently. The generation is a hint and carries no pointers. A thread reserves 64 object identity hashes at a time. The sweep records its last survivor so returning a graph needs no second walk.

A running job uses thread-local heap pointers, allocation counters, a collection flag and a pending exception. A suspension detaches that state, and the next worker restores it. A collector runs synchronously to completion and cannot suspend with a nonempty mark worklist. A worker collects its heap with its result or pending exception rooted before publishing completion. The worker detaches the surviving graph from its thread-local state before publication. The owner waits for completion before attaching that graph to its own heap. Pool threads can then run unrelated jobs without inheriting managed state. Reachable task handles trace cached references and exceptions. A GC poll can adopt completed results or detach a job whose handle is unreachable. The scheduler disposes of a detached job’s graph after completion. No collector walks another running thread's root frames. `CSXX_GC_STATS` reports the initial heap including transferred results and excludes private worker allocation peaks.

[Worker closure conversion](../src/functional/workers.rs) lowers a lambda to a private static async method. A binding proven to have no writes or address escapes can use the value packet directly. Mutable scalar captures use reference-counted native cells with a managed wrapper per heap. [LLVM](../src/llvm/shared.rs) emits naturally aligned monotonic loads and stores, and sequentially consistent read-modify-write operations for `Interlocked`. A mutable string binding keeps a locked native copy and creates a local managed string on read. Scalar array proxies retain the storage allocation while each collector traces only local headers. Equality and hashing preserve the backing array identity. No proxy can address a traced reference element. The reuse cache skips proxies and storage with outstanding references.

A cancellation source owns a read-only token field. Capturing a source recreates that field locally. Each managed token wrapper holds one reference to native state with an atomic reference count, an atomic flag and a list of parked timer jobs. A second parameter mask identifies tokens. The launcher retains each state before starting a worker and places a wrapper on the worker heap. Each collector releases its wrapper independently. A release store publishes cancellation and acquire loads observe it.

Each cancellable delay registers one monotonic deadline. Its job holds the token wrapper alive on its suspended heap. Under the pool lock, registration rechecks the flag to catch cancellation during suspension. Expiration and cancellation remove the job from both the token list and the indexed timer heap before a worker can resume it. Canceling a token with `k` timers among `n` total timers costs `O(k log n)` without scanning unrelated jobs. The scheduler only manipulates native metadata. The resumed coroutine checks the flag and raises any cancellation on its own heap.

The timer heap uses the same nanosecond clock as `Stopwatch` and native traces.
The clock is `CLOCK_MONOTONIC_RAW` on macOS, `CLOCK_MONOTONIC` on Linux
and a scaled performance counter on Windows. On Windows a lazy waiter
arms one relative timer for the earliest deadline. It holds the pool lock
while rechecking time, moving expired jobs to the queue and arming the
next deadline. Removing cancellable timers also updates the next wakeup.
Only workers execute continuations. Shutdown drains jobs before joining
the waiter and closing its handles. Unix workers and the Windows fallback
check the same heap after timed condition waits.

Native threads use pthreads on Unix and `_beginthreadex` on Windows. A process-wide lock protects the compute queue, deadlines, waiters and capacity. Native threads are joined at normal shutdown. Object identities use atomics. Console calls use stream locks. The [HTTP completion loop](http-async.md) submits each finished request to the compute queue once. Normal shutdown waits for outstanding transfers before stopping the loop. The [task guide](tasks.md) covers observable scheduling, resource limits and failure modes.

[Group signals](../runtime/groups.c) observe native jobs under the same scheduler lock. Each observer records a position and a native notification target. The owner's managed group keeps the corresponding input handles alive. A single completion can publish several groups or a chain of groups. An iterative queue processes these notifications before a waiter consumes its signal. Releasing the final completion flag is the last access to that job. Only the owner adopts input graphs and materializes ordered results. An abandoned group unlinks its subscriptions during GC.

A [concurrent queue](concurrent-queue.md) shares a native FIFO through reference-counted wrappers on each heap. A queue-specific lock protects its blocks. The [bounded collection](bounded-queue.md) checks capacity, completion and disposal under the same lock. Copying strings into native storage avoids carrying a managed pointer across heaps.

[Binary streams](streams.md) support synchronous and asynchronous transfers. File streams own a collector-managed handle. The compiler lowers `using` to exception-safe cleanup. [Async disposal](async-disposal.md) uses the same regions with a suspending `finally`. The pending result or exception stays rooted until cleanup finishes.

A [stream job](../runtime/stream_async.c) retains the file handle and scalar array storage, including a cursor for the position, length and reservation flag. A private proxy on the file worker heap points at the scalar storage. The generated code accesses the same cursor through the base stream layout, including after an upcast. The worker publishes cursor updates with release ordering before clearing the reservation. Owner operations check with acquire ordering. Closing or starting another transfer during a reservation is rejected. A file-to-file copy consumes one job and one fixed-size scratch block for the whole transfer.

Whole-file binary reads of ordinary nonempty files use the reported size to fill a single managed array. A shared byte array uses atomic element accesses. Whole-file async writes copy input before submission. Stream writes retain the buffer until completion.

[File workers](../runtime/files.c) have their own bounded queue consumers. The launcher copies text, paths and cancellation state into a private job heap. For line writes, it flattens a snapshot with host line endings before queueing the job. A file worker performs blocking I/O, closes the stream and uses the same completion path as a compute job. No extra compute job waits on the file. [File semantics](file-async.md) describe error and cancellation boundaries.

## Text and HTTP

The [native text operations](../runtime/csxx.c) search the UTF-8 byte representation of validated strings. The runtime uses a bounded short-pattern search or a Knuth-Morris-Pratt prefix table for longer patterns. Splitting counts the matches to size the result array and records a tracing map for its string elements. Substring indices count UTF-16 code units. The runtime rejects a boundary inside a non-BMP scalar to keep the result valid UTF-8. `Parse` and `TryParse` share an integer decoder. The latter writes to caller storage and reports failure as a boolean.

The [HTTP library](../stdlib/Http.csxx) validates requests and translates native failures into catchable exceptions. A specialized task launcher snapshots the method, URL, payload, media type, optional bearer token, timeout and cancellation token for the [transport](../runtime/http.c). A single process-wide event loop drives libcurl multi on Unix and asynchronous WinHTTP on Windows. The private task heap remains idle until a compute worker decodes a terminal response or raises an exception. Synchronous client methods wait on this same path.

The linker includes the HTTP runtime only for programs using that library. macOS and Linux use libcurl. Windows uses WinHTTP. The [integration tests](../tests/http.rs) run a local TCP server and check actual request bytes, status handling, timeouts and recovery. [SDK verification](../tools/verify_apps.py) sends the native applications to a loopback receiver and checks that Taskbook sends only counts.

The [native listener](http-server.md) uses a [socket transport](../runtime/listener.c) and a [process-wide poll loop](../runtime/listener_async.c). Submission reserves one of 1–1,024 active slots per server and creates an isolated job. A private handle retains the native socket table until completion. Stop marks the table closed and wakes the loop. A pending accept retains the listening descriptor until the loop removes it from polling. A reply transfers its connection to the loop. The loop either closes it or retains just an idle descriptor, native table reference, request count and deadline. Only readable connections compete with fresh accepts. A rotating cursor selects active slots. The reactor polls each listening descriptor once per turn and stops attempting accepts on it after the first would-block result. No reactor traverses a caller's managed objects. Workers decode complete UTF-8 requests and construct managed response handles on their private heaps. [Buffer accounting](http-server.md#buffer-budgets) reserves header space per slot and charges shared body capacity before the transport accepts an upload or snapshots a response. Asynchronous replies combine headers and payload into one native allocation. A single cursor advances across short writes. [Per-request timing](listener-profile.md) follows completion through task delivery and response. The [concurrent API](../examples/ConcurrentApi/README.md) keeps handlers independent by registering several accepts and tracking the resulting tasks.

The [channel implementation](../runtime/channels.c) shares native data between private endpoint wrappers. Waiting readers and writers use scheduler promises. The same lock serializes delivery, cancellation and completion. Pending operations do not occupy compute workers. A zero-capacity channel pairs a reader and a writer directly. See the [channel guide](channels.md) for restrictions.

## Collections and overloads

The [standard library loader](../src/stdlib.rs) embeds the [exception](../stdlib/Exception.csxx), [list](../stdlib/List.csxx), [dictionary](../stdlib/Dictionary.csxx) and [key-value pair](../stdlib/KeyValuePair.csxx) sources at compiler build time. Namespace lookup records which templates are needed. Only those templates and their dependencies enter generic expansion. The compiler reserves `System` for these declarations and built-ins. Private compiler operations implement value defaults, equality, hashing and runtime checks inside the supplied collection types.

Lists double their backing array on demand. Appending is amortized constant time. Inserting and removing can shift a suffix. Dictionaries use bucket chains, cached hashes and a free list. Growth rehashes occupied slots, and removal clears both the key and the value so the collector can reclaim unreachable objects. Hash lookup is constant time on average for well-distributed keys and linear in the worst case. Iteration scans the used slots and skips deleted entries. A version check detects structural changes during iteration.

[LLVM lowering](../src/llvm/collections.rs) hashes strings by UTF-8 bytes and objects by stable allocation IDs. Struct keys use the declared fields in order, excluding padding. Equality checks disambiguate collisions. The emitter retains the collection, key and intermediate managed values across calls that can collect. An indexer compound assignment evaluates its receiver and key, gets the old value, evaluates the right operand and calls the setter.

[Overload resolution](../src/sema/overloads.rs) filters candidates by accessibility, arity, conversions and receiver kind. Argument expressions are checked once. A unique best candidate must beat every competing signature at the nearest applicable declaration level. Calls bind to function IDs during semantic analysis. An interface call first selects the overload statically and then dispatches that exact signature using the concrete class tag.

## Measuring performance

The [runtime notes](performance.md) cover input buffering, integer decoding, ASCII handling and bounded small-object reuse. The [worker benchmark](tasks.md#measure-worker-reuse) measures scheduling overhead separately.

The [request log workload](../benchmarks/workload) compares native CSharpX, Rust and .NET Native AOT executables on deterministic input. It verifies every output before reporting startup, complete-process throughput, maximum resident set size and executable size. Run `python3 benchmarks/workload.py --rows 100000 --rounds 12 --output results.json` on macOS or Linux with the benchmark prerequisites. The [measurements](../benchmarks/results/README.md) describe one machine and one workload.


Run `python3 benchmarks/compare.py`. The [benchmark](../benchmarks/compare.py) builds the CSharpX and Rust programs, then counts primes up to one million using the same trial division algorithm. Each executable runs three warm-ups and 20 timed trials in alternating order. Every run must print `78498`. The script reports median and range from process startup through exit, including output and excluding compilation. It uses Clang `-O2` and rustc `-C opt-level=2`.

This workload exercises integer loops, branches and remainders. Use the log workload for runtime input, string parsing, dictionaries, allocation pressure and I/O. Validate equal results before comparing timings. Record the CPU, compiler versions, target instruction set, safety checks, peak memory, binary size and full and incremental build times.

## Functions and sequences

The [closure conversion pass](../src/functional.rs) runs after namespace resolution. It constructs a nominal delegate signature, a concrete class for each callable and managed cells for mutable captures. A method group saves its receiver once. Lambda calls read captured cells each time. [Multicast operations](../src/functional/multicast.rs) use typed arrays and [specialized helpers](../stdlib/Delegates.csxx). The GC traces these classes and arrays through the same descriptors as user objects. The program cannot access the private identity tokens used by invocation-list comparison.

[Query translation](../src/functional/linq.rs) resolves the element and selector types before requesting a concrete operation in the [sequence library](../stdlib/Linq.csxx). Captured predicates and selectors stay reachable through the sequence. Each ordinary enumeration constructs a new cursor.

After overload resolution and specialization, the [array query pass](../src/sema/linq.rs)
can replace a direct integral filter, projection and sum with a typed
helper. The helper keeps the original array rooted in its first argument.
A nonempty check precedes a single checked address lookup, which also
resolves worker proxies. Array length is immutable, the collector is
nonmoving, and the index advances from zero only while it is below the
length. Even at the maximum length the increment fits in `int`. LLVM
therefore needs only a typed offset and the usual scalar load in the loop.
The shared-array path keeps atomic loads. The helper is built before GC
and exception analysis so captured cells, nested allocations and failures
use the normal native calling convention. The [language notes](functions.md) describe materialization points, complexity and compatibility limits.

The [routing library](routing.md) maps request paths to delegates using literal precedence. The [store service](../examples/StoreApi/README.md) uses [separate SQLite reader and writer tasks](latency.md). Conditional writes and conflict checks share a transaction. [OrdersApi](../examples/OrdersApi/README.md) combines [HTTPS](http-server.md#https), [bearer authentication](middleware.md) and a [PostgreSQL pool](postgres.md). PostgreSQL also supports asynchronous statements on a libpq socket loop. SQLite statements execute synchronously.

## Formal verification

The [contract verifier](../src/proof/mod.rs) checks scalar static methods annotated with `[Requires]`, `[Ensures]`, `[Invariant]`, and `[Decreases]`. Predicates are ordinary pure CSharpX boolean or integer methods in the same project. Verification generates SMT-LIB queries for Z3 to prove preconditions at direct call sites, loop invariants, termination measures, absence of division/shift faults, optional `--deny-overflow` arithmetic bounds, and postconditions ([contract proof guide](proofs.md)).

When `--lean` is supplied, `csxx` emits standalone Lean 4.24.0 proof scripts and replays them with `-DwarningAsError=true`. Passing `--llvm` cross-checks the emitted textual LLVM IR for the verified call graph, and `--elf` on supported [closed programs](closed-programs.md) verifies the exact machine-code bytes of a Linux x86-64 ELF executable against its specification. Separate [Lean 4 runtime and library models](../formal/README.md) check invariants for byte search, packed 8-digit decimal prefixes, open-addressed dictionary probing, task publication, cancellation, heap transfer, adaptive GC thresholds, and the StoreApi batch commit protocol.

## Roadmap

The 0.36 public beta build consolidates the 0.19–0.36 development milestones against the [beta evaluation criteria](roadmap.md). The last column records work that remains open.

| Area | Available in 0.36 beta | Next steps |
| --- | --- | --- |
| Core language | Top-level statements and functions, target-aware `#if` conditional compilation & `<DefineConstants>`, `ImplicitUsings`, `global using`, `const`, `static T()`, `: this(...)`, `in`/`params`/optional parameters, raw strings, downcasts & `as`, interpolation, checked arithmetic, narrow and unsigned integers, 128-bit `decimal`, nullable value types `T?`, scalar spans and bounded `stackalloc`, full LE/BE `BinaryPrimitives`, `XxHash32`, `Utf8Parser`, vectors, rectangular arrays, `struct` constructors and methods, enums, floats and doubles | Additional numeric conversions and broader C# 14 syntax coverage |
| Formal verification | Z3 method contracts (`csxx prove`, `--prove`), Lean 4.24.0 certificate replay, LLVM IR call checks, closed Linux x86-64 ELF proofs and 260+ Lean runtime models | Broader data-type support in contracts and mechanized HIR-to-IR lowering |
| Objects | Generic positional `record` classes and `record struct`s, typed equality, single inheritance, abstract and virtual methods, constructors, auto-properties, computed properties and generic interfaces | Interface inheritance, restricted-access `init` and record inheritance |
| Control flow | [Nested property patterns](language.md#property-patterns), [pattern bindings and positional records](language.md#pattern-variables-and-positional-records), switch, conditional access, explicit exceptions, typed runtime faults, `Exception.StackTrace` across `async`/`await`, `using`, `await using`, cleanup, `ref` and `out` arguments | Exception filters and additional recoverable host errors |
| I/O, OS & Web | Synchronous and asynchronous seekable and non-seekable streams (`FileStream`, `MemoryStream`, `NetworkStream`, `NamedPipe*Stream`), raw TCP/UDP/`AF_UNIX` `System.Net.Sockets`, cross-platform `System.IO.Pipes`, interactive streaming `Process.Start` & `Process.Run`, zero-copy `MemoryMappedFile`, `FileInfo`/symlinks/hardlinks/`UnixFileMode`/`FileStream.Lock`, Win32 `Registry`, asynchronous HTTP client with cancellation, `0.0.0.0`/IPv6 `kqueue`/`epoll` HTTP/1.1 & OpenSSL 3 HTTPS reactor, binary bodies, Multipart, SSE, RFC 6455 WebSockets and routing | HTTP/2 and kernel completion APIs (`io_uring` / IOCP) |
| Databases | SQLite WAL, pooled PostgreSQL, async `libpq` PostgreSQL commands and pool waits, transactions and positional parameters | Schema migrations and streaming row cursors |
| JSON | Read-only document views, typed scalars, arrays, nested positional records and dictionaries | Streaming JSON readers/writers and custom converters |
| Concurrency | Static and instance `async` methods, stackless continuations, timers, pooled isolated workers, bounded submission, task groups, cooperative cancellation, shared worker captures, deep-immutable `record`/`T?` message passing across `Channel<T>` and queues, [blocking collection waits](bounded-queue.md) and atomic updates | Managed mutable graph sharing, general synchronization and `IAsyncEnumerable<T>` |
| Platforms | Native builds, `OperatingSystem` & `RuntimeInformation`, and `--target` cross-compilation across Linux, macOS and Windows (`x86_64` and `aarch64`), freestanding `wasm32-unknown-unknown`, `wasm32-wasip1`, `aarch64-apple-ios` and `aarch64-linux-android` | Bare-metal / UEFI target startup stubs |
| Memory, FFI & COM | [Three memory profiles](memory.md) (`Managed` tracing GC, `Hybrid` `NativeBuffer<T>`/`NativeMemory` with cross-task `Move()`, and `Freestanding --no-gc`), scoped `unsafe` pointers, C FFI 2.0 (`SetLastError = true`, target-aware struct-by-value C ABI, `[UnmanagedCallersOnly]` callbacks, dynamic `dlopen`/`LoadLibraryW`, `Marshal`), Native AOT Windows COM Interop (`[ComImport]` & `new IComInterface()`), and [headers and layout checks](native-abi.md) | Custom allocator hooks and COM connection points |
| Editor | VS Code extension, standalone LSP, debounced live unsaved diagnostics, project completion, Go to Definition, Find References, cross-file Rename and signature help | Semantic tokens and code actions |
| Reuse and libraries | Namespaces, generic method inference, constraints, variance, generic virtual dispatch, `HashSet<T>`, `StringBuilder`, `Regex`, `DateTimeOffset`/`TimeSpan`/`Guid`, `Environment` and source libraries | More contextual overloads and additional constraint forms |
| Functions and queries | Named and multicast delegates, closures, worker lambdas, deferred LINQ, single-pass array query fusion, hash grouping, joins and multi-key sorting | Events and general async delegates |
| Dependencies and testing | `.NET`-familiar CLI (`new`, `add`, `restore`, `build`, `run`, `test`, `publish`, `watch`), SemVer range solver, deterministic `csxx.lock`, HTTPS SHA-256 pins and native tests | Public package registry index and test filtering |
| Debugging and performance | Full local-variable DWARF (`.dSYM` on macOS) and Windows CodeView `.pdb` symbols, managed stack traces, Rust-parity log optimizations and 337-case Roslyn differential suite | Profiler symbol integration and broader differential benchmarks |
| Distribution and stability | Multi-host SDK ZIPs, shell/PowerShell installers, Homebrew tap, WinGet manifests, PEP 427 Python wheels, VSIX and third-party notices | Independent first-use usability trials, formal language specification and publisher code signing |
