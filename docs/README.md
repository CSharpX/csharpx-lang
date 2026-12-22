# CSharpX Documentation

This directory contains the engineering guides, language reference, formal verification notes, and performance reports for CSharpX (`0.34` development on `main`; `0.29.1` latest tagged SDK preview).

Browse interactively with live search and category filtering on the [CSharpX Documentation site](https://csharpx.github.io/csharpx-lang/docs/).

## 1. Getting started, CLI & packages

- [Install the CSharpX preview](install.md) — Automated installers, offline ZIP extraction, `PATH` configuration, host toolchain prerequisites, and clean removal.
- [Find and run a native program](first-run.md) — Creating a project, checking types without Clang, `--print-path`, `--json` build output, and running standalone binaries outside the project folder.
- [Source packages](packages.md) — Packaging libraries with `csxx pack`, SemVer dependency resolution, deterministic `csxx.lock` lockfiles, SHA-256 pins in `.csxxproj`, local caches, HTTPS registries, and `csxx restore --locked`.
- [Incremental builds and compilation cache](incremental-builds.md) — Content-addressed AST, typed HIR, LLVM IR, and object reuse, `CSXX_BUILD_TRACE=1`, and `--no-cache`.
- [VS Code and Language Server](../editors/vscode/README.md) — Building the `.vsix` extension, live debounced diagnostics, completion, hover, Go to Definition, Find References, cross-file Rename, Signature Help, and running the standalone Node.js stdio LSP server.

## 2. Language reference & C# 14 compatibility

- [CSharpX language guide](language.md) — Complete tour of the supported C# 14 subset: top-level programs, `T?`, `decimal`, narrow scalars, `struct` methods, pattern matching, positional `record` classes and `record struct`s, generics, `HashSet<T>`, `StringBuilder`, `Regex`, `DateTimeOffset`/`Guid`, `Environment`/`Process`, exceptions, delegates, LINQ, cross-compilation (`--target`), and native tests.
- [C# source compatibility](compatibility.md) — Detailed feature and standard-library boundary matrix plus differential testing against Roslyn.
- [Native enums](enums.md) — `int` and `long` backed enumerations, explicit casts, bitwise flags, `HasFlag`, and string formatting.
- [Generic methods and type inference](generic-inference.md) — Type argument deduction from expressions, lambdas, method groups, spans, constraints, variance, and generic virtual dispatch.
- [Delegates, closures and LINQ](functions.md) — Nominal and built-in delegates, multicast invocation, mutable capture cells, deferred LINQ operators, joins, grouping, and single-pass array query fusion.
- [Native JSON](json.md) — Two-pass UTF-8 validation and token scanning, `JsonDocument`, `JsonSerializer`, nested positional records, arrays, and dictionaries.
- [Recovering from runtime faults](runtime-faults.md) — Catchable null, bounds, division-by-zero, overflow, and format faults, `Exception.StackTrace` call-chain unwinding (`CSXX_STACK_TRACE=1`), vs unrecoverable host errors.

## 3. Spans, numerics, memory & C interoperability

- [Scalar spans and binary views](byte-views.md) — `Span<T>` and `ReadOnlySpan<T>` across eight scalar types, `stackalloc` frame budgets, `IndexOfAnyInRange`, `XxHash32`, and `BinaryPrimitives.ReadUInt64LittleEndian`.
- [Parsing UTF-8 integer fields](utf8-parsing.md) — Zero-allocation `Utf8Parser.TryParse` and span `T.Parse` / `T.TryParse` with inline digit decoding and 8-byte SWAR prefix checks.
- [Byte memory and buffer pools](byte-memory.md) — Array-backed `Memory<byte>`, `ReadOnlyMemory<byte>`, and `MemoryPool<byte>.Shared` rentals across `await` suspensions.
- [Memory-backed asynchronous stream transfers](stream-memory.md) — Using pooled `Memory<byte>` slices safely with `Stream.ReadAsync`, `WriteAsync`, and cancellation.
- [Unsigned bytes](byte.md) — `byte` representations, array layout, arithmetic promotion, and binary buffer idioms.
- [Integer arithmetic and checked overflow](numerics.md) — Signed and unsigned 32/64-bit integers, literal typing, conversions, and `checked` / `unchecked` semantics.
- [Memory management in CSharpX](memory.md) — Thread-private nonmoving mark-and-sweep heaps, safepoints, task graph transfer, and scoped `unsafe` scalar pointers.
- [Native C imports and ABI layout checks](native-abi.md) — C FFI 2.0: `IntPtr`/`UIntPtr`, `void*`/`T*`, target-aware struct-by-value ABI lowering, `[UnmanagedCallersOnly]` C callbacks, dynamic `[DllImport("lib")]` (`dlopen`/`LoadLibraryW`), `Marshal`, `csxx emit-header`, and `csxx abi` struct layout verification.

## 4. Concurrency, async tasks & streams

- [Native tasks](tasks.md) — LLVM stackless coroutines, static and instance `async` methods, isolated worker heaps, `Task.Run`, worker closures, `Interlocked`, `CancellationToken`, and monotonic `Stopwatch` timestamps.
- [Task.WhenAll and Task.WhenAny](task-composition.md) — Group signals, ordered result adoption, exception propagation, and timeout patterns.
- [Asynchronous channels](channels.md) — Bounded and unbounded `Channel<T>` pipelines, `WaitToReadAsync`, backpressure, and lock-free string, `T?`, and deep-immutable `record` handoff.
- [ConcurrentQueue\<T\>](concurrent-queue.md) — Thread-safe lock-protected native FIFO queues shared across isolated worker heaps.
- [Bounded producer and consumer queues](bounded-queue.md) — `BlockingCollection<T>` capacity limits, synchronous waits, millisecond timeouts, and cancellation.
- [Binary files, streams and disposal](streams.md) — `FileStream`, `MemoryStream`, deterministic `using` cleanup, and asynchronous binary transfers.
- [Asynchronous file operations](file-async.md) — Whole-file `ReadAllBytesAsync`, `ReadAllTextAsync`, `ReadAllLinesAsync`, and atomic snapshot writes on dedicated file workers.
- [Asynchronous disposal](async-disposal.md) — `IAsyncDisposable` and `await using` lowering across suspending `finally` regions.
- [Asynchronous HTTP](http-async.md) — Non-blocking `HttpClient` requests over `libcurl` multi (Unix) and asynchronous WinHTTP (Windows) with timeouts and cancellation.

## 5. Native services, security & databases

- [Native HTTP and HTTPS services](http-server.md) — `0.0.0.0` and IPv6 `kqueue`/`epoll` socket reactor (up to 65,536 slots), binary `RawBody`, Multipart uploads, URL/query decoding, SSE (`HttpEventStream`), RFC 6455 WebSockets (`HttpWebSocket`), and OpenSSL 3 TLS listeners.
- [Routing HTTP requests](routing.md) — Path templates, literal precedence, parameter extraction, and handler dispatch with `CSharpX.Routing`.
- [Authentication, middleware and request logs](middleware.md) — Scoped HMAC/RSA JWT verification, fixed-window rate limiting, structured JSON logs, and header redaction.
- [Operating the OrdersApi preview](service-operations.md) — TLS certificate rotation, health/metrics endpoints, read-only ingress checks, and graceful connection draining.
- [Native SQLite](sqlite.md) — Direct `System.Data.Sqlite` C bridge, WAL configuration, transactions, positional parameters, and prepared statement caching.
- [Native PostgreSQL pools and async queries](postgres.md) — Dynamic `libpq` 5 loading, connection pooling, asynchronous socket polling, cancellable pool leases, and transactions.

## 6. Formal verification & machine-checked proofs

- [Proving CSharpX contracts](proofs.md) — Writing `[Requires]`, `[Ensures]`, `[Invariant]`, and `[Decreases]`, counterexample inspection with Z3, Lean 4.24.0 proof certificates, and `--llvm` IR checks.
- [Checking a closed program and its Linux image](closed-programs.md) — Whole-program `--whole` verification and exact x86-64 Linux ELF binary decoding proofs (`--elf`).
- [Formal models in Lean 4](../formal/README.md) — Machine-checked theorems covering byte search, packed decimal prefixes, open-addressed hash tables, task publication, heap transfer, GC pause bounds, and StoreApi batch commits.

## 7. Compiler architecture, codegen & GC internals

- [CSharpX language and compiler design](design.md) — End-to-end pipeline from Tree-sitter C# parsing, generic specialization, and HIR passes to LLVM IR emission, coroutine splitting, and C runtime linking.
- [Bounds checks in scalar loops](bounds-checks.md) — Guarded array/span length snapshots and elimination of redundant runtime bounds checks in counted loops.
- [LLVM optimizations in 0.32](codegen32.md) — Small-helper and span-scanner inlining, guarded `List<T>` / `Dictionary<TKey, TValue>` / array indexing, and `XxHash32` fast paths.
- [Native code generation in 0.33](codegen33.md) — Call-graph effect propagation, LLVM parameter/function attributes, cold fault outlines, and worker startup costs.
- [Managed heap profiles](gc-profile.md) — Per-task allocation counters, graph transfers, `CSXX_GC_PROFILE_MODE=summary`, and `CSXX_GC_PROCESS_REUSE_BYTES`.
- [Compare GC pause targets and task array reuse](gc-pause.md) — Per-heap adaptive threshold feedback and zero-copy transfer of private scalar arrays across worker boundaries.

## 8. Benchmarks, reliability & release gates

- [Native performance measurements](performance.md) — Serial and 8-worker log comparisons against `-O2` Rust and .NET Native AOT, prime sieve checks, and SQLite writer reuse measurements.
- [Measuring the request log](log-performance.md) — Methodology for A/B compiler controls, non-escaping `Split` view reuse, and reusable byte-block scanners.
- [Profiling loopback HTTP requests](listener-profile.md) — Per-request phase timestamps across accept, parse, worker queue, handler execution, and socket write.
- [Measuring loopback listener capacity](listener-capacity.md) — Open-loop scheduled arrivals, overload shedding, and latency percentiles.
- [Backend verification and endurance testing](backend-stability.md) — Contention, crash recovery, rollback integrity, and multi-minute soak tests across `InventoryApi`, `StoreApi`, and `OrdersApi`.
- [StoreApi latency under contention](latency.md) — Reader/writer separation, WAL checkpoint behavior, adaptive grouping, and 0.34 queue draining experiments.
- [StoreApi on a Windows 11 persistent volume](windows-store-0291.md) — Physical NVMe durability and tail-latency measurements in `0.29.1`.
- [Windows StoreApi measurements in 0.30 development](windows-store-030.md) — Mixed read/write arrivals and WAL sync diagnostics on Windows.
- [Native task soak test](soak.md) — Long-running multi-worker stress verification under normal and forced (`CSXX_GC_STRESS=1`) collections.
- [Independent first-use trials](first-use-trials.md) — Protocol for evaluating fresh developer onboarding and diagnostic clarity prior to beta.
- [Road to a public beta](roadmap.md) — Milestone evaluation windows (`0.19` through `0.34`) and hard beta exit criteria.
- [Contributing to CSharpX](CONTRIBUTING.md) — Building, linting, running Rust and Python verification suites, LLDB/GDB debugging, and packaging SDK archives.
