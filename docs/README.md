# CSharpX Documentation

Choose the version you are using or [search the published documentation](https://csharpx.org/docs/).
The accelerator guides below describe the experimental branch in this checkout.

| Version | Where to start |
| --- | --- |
| 0.37.0-beta.1 · public SDK | [Install](install.md) · [First run](first-run.md) · [0.37 language reference](https://github.com/CSharpX/csharpx-lang/blob/v0.37.0-beta.1/docs/language.md) |
| 0.42.0-beta.1 · development | [Build from source](https://github.com/CSharpX/csharpx-lang/blob/main/README.md#build-from-source) · [Migrate from 0.37](stability.md#upgrading-from-037) |
| 1.0.0-rc.4 · internal rehearsal | [Four-host results](quality-results.md) · [Review the CI runs](release-rehearsal.md#review-the-rc4-runs) · [Requirements for 1.0](roadmap.md#release-decision) |

## Accelerator experiment

Use the compiler and examples from `experiment/csxx-cuda-ascend` together. The public SDK
and the guides on `main` can differ from this branch. NVIDIA and Ascend device execution
still needs [hardware validation](gpu-broadcast-validation.md#reproduce-on-both-hardware-families).

- [CSharpX kernels and TorchSharp](gpu.md) covers source compatibility, CPU execution, CUDA, Ascend 950 and Atlas A2/A3.
- [Broadcast matmul validation](gpu-broadcast-validation.md) separates CPU results and code generation checks from the steps to run on CUDA and Ascend hardware.
- [API inventory](gpu-api.md), [CUDA call paths](gpu-cuda-routes.md) and [Ascend limitations](gpu-ascend-unsupported.md) distinguish matching declarations from runtime behavior.
- [Compiler tasks](gpu-compiler-tasks.md), [implementation notes](gpu-compiler-next.md) and the [design guide](gpu-compiler.md) cover compiler changes and acceptance tests.
- For the latest numerical work, see [renorm precision and mutation checks](gpu-compiler-next.md#p0141-precision-boundaries-in-covariance-and-complex-infinity-norms) and [two-axis broadcasting and saved values](gpu-compiler-next.md#p0142-two-axis-matrix-broadcasting-and-saved-values).
- [tile-rs examples](gpu-tile-rs.md) and [dispatch results](gpu-tile-dispatch.md) document the sample workloads and backend choices.
- [GPU compiler reading notes](gpu-references.md) connect 15 projects to the design and tests.

## 1. Getting started, CLI & packages

- [Compatibility contract and beta migration](stability.md) — Supported project and tool inputs, observable behavior, preview boundaries, upgrade checks and data rollback.
- [Install the CSharpX preview](install.md) — Automated installers, offline ZIP extraction, `PATH` configuration, host toolchain prerequisites, and clean removal.
- [Find and run a native program](first-run.md) — Creating a project, checking types without Clang, `--print-path`, `--json` build output, and running standalone binaries outside the project folder.
- [Source packages](packages.md) — Packaging libraries with `csxx pack`, preview `.csxxlib` source and bitcode bundles (`<CsxxLibReference>`), SemVer dependency resolution, deterministic `csxx.lock` lockfiles, SHA-256 pins in `.csxxproj`, local caches, HTTPS registries, and `csxx restore --locked`.
- [Incremental builds and compilation cache](incremental-builds.md) — Order-independent and line-shift-resilient HIR body caching, content-addressed AST/LLVM IR/object reuse, ThinLTO/PGO/sanitizer/fuzzer build flags, `CSXX_BUILD_TRACE=1`, and `--no-cache`.
- [VS Code and Language Server](../editors/vscode/README.md) — Building the `.vsix` extension, live debounced diagnostics, Semantic Tokens, Inlay Hints, Quick-Fix Code Actions (`CSXX2034`, `CSXX2036`, missing `using`), completion, hover, Go to Definition, Find References, cross-file Rename, Signature Help, and running the standalone Node.js stdio LSP server.

## 2. Language reference & C# 14/15 compatibility

- [CSharpX language guide](language.md) — Complete tour of the supported C# 14/15 subset: top-level programs, `struct : IInterface` & `static abstract`, `Option<T>` & `Result<T, TError>` with exhaustive `switch` (`CSXX2036`), `T?`, `decimal`, `yield return` iterators, `<SourceGenerator>` & pure `const` functions, positional `record` classes and `record struct`s, generics, collections, exceptions, delegates, LINQ, 14-target cross-compilation (`--target`), and native tests.
- [C# source compatibility](compatibility.md) — Detailed feature, memory-profile, and standard-library boundary matrix plus differential testing against Roslyn.
- [Native enums](enums.md) — nested and namespace-level enumerations with fixed-width integer storage, explicit casts, bitwise flags, `HasFlag`, and string formatting.
- [Generic methods and type inference](generic-inference.md) — Type argument deduction from expressions, lambdas, method groups, spans, value-type interface & `static abstract` constraints, variance, and generic virtual dispatch.
- [Delegates, closures and LINQ](functions.md) — Nominal and built-in delegates, multicast invocation, mutable capture cells, `yield return` iterators, deferred LINQ operators, joins, grouping, and single-pass array query fusion.
- [Native JSON](json.md) — Two-pass UTF-8 validation and token scanning, `JsonDocument`, `JsonSerializer`, `[JsonSerializable]` `JsonSerializerContext`, nested positional records, structs, arrays, and dictionaries.
- [Recovering from runtime faults](runtime-faults.md) — Catchable null, bounds, division-by-zero, overflow, and format faults, `Exception.StackTrace` call-chain unwinding (`CSXX_STACK_TRACE=1`), vs unrecoverable host errors.

## 3. Spans, numerics, memory, SIMD & C interoperability

- [Spans, `ref struct`, and binary views](byte-views.md) — Generalized `Span<T>` and `ReadOnlySpan<T>` across scalars and arbitrary `struct`s, user-defined `ref struct` views, Roslyn two-level `scoped` escape checking, `stackalloc` frame budgets, `IndexOfAnyInRange`, `XxHash32`, and `BinaryPrimitives`.
- [Parsing UTF-8 integer fields](utf8-parsing.md) — Zero-allocation `Utf8Parser.TryParse` and span `T.Parse` / `T.TryParse` with inline digit decoding and 8-byte SWAR prefix checks.
- [Byte memory and buffer pools](byte-memory.md) — Array-backed `Memory<byte>`, `ReadOnlyMemory<byte>`, and `MemoryPool<byte>.Shared` rentals across `await` suspensions.
- [Memory-backed asynchronous stream transfers](stream-memory.md) — Using pooled `Memory<byte>` slices safely with `Stream.ReadAsync`, `WriteAsync`, and cancellation.
- [Unsigned bytes](byte.md) — `byte` representations, array layout, arithmetic promotion, and binary buffer idioms.
- [Integer arithmetic and checked overflow](numerics.md) — Signed and unsigned 32/64-bit integers, literal typing, conversions, and `checked` / `unchecked` semantics.
- [Memory management in CSharpX](memory.md) — Four selectable profiles (`Managed` nonmoving per-thread GC, `Hybrid` `NativeBuffer<T>` / `NativeArena` + `[MustDispose]` linear RAII, `Freestanding --no-gc`, and zero-`libc` `Kernel --bare-metal`), `[LinkerSection]`, `[PanicHandler]`, and `NativeMemory.SetAllocator`.
- [Native C imports, layout, SIMD & COM](native-abi.md) — C FFI 2.0, `[StructLayout(LayoutKind.Explicit)]`/`[FieldOffset]`, `[InlineArray(N)]`, `unsafe fixed`, `Volatile`, hardware `Vector128<T>`/`Vector256<T>` SIMD (`Sse2`, `Avx2`, `AdvSimd`), bare-metal/UEFI linker scripts, Native AOT Windows COM Interop, `csxx emit-header`, and `csxx abi`.

## 4. Concurrency, async tasks & streams

- [Native tasks](tasks.md) — LLVM stackless coroutines, inline `ValueTask<T>` completion, caller-frame coroutine fusion, `IAsyncEnumerable<T>` (`await foreach`), `Task.RunScoped` zero-copy worker borrows, `ImmutableArray<T>`, `NativeArena.Move()`, `Interlocked`, `CancellationToken`, and `Stopwatch`.
- [Task.WhenAll and Task.WhenAny](task-composition.md) — Group signals, ordered result adoption, exception propagation, and timeout patterns.
- [Asynchronous channels](channels.md) — Bounded and unbounded `Channel<T>` pipelines, `WaitToReadAsync`, backpressure, and string, `T?`, `ImmutableArray<T>`, `[MustDispose]` `Move()`, and deep-immutable `record` handoff.
- [ConcurrentQueue\<T\>](concurrent-queue.md) — Thread-safe lock-protected native FIFO queues shared across isolated worker heaps.
- [Bounded producer and consumer queues](bounded-queue.md) — `BlockingCollection<T>` capacity limits, synchronous waits, millisecond timeouts, and cancellation.
- [Binary files, streams and disposal](streams.md) — `FileStream`, `MemoryStream`, deterministic `using` cleanup, and asynchronous binary transfers.
- [Asynchronous file operations](file-async.md) — Whole-file `ReadAllBytesAsync`, `ReadAllTextAsync`, `ReadAllLinesAsync`, and atomic snapshot writes on dedicated file workers.
- [Asynchronous disposal](async-disposal.md) — `IAsyncDisposable` and `await using` lowering across suspending `finally` regions.
- [Asynchronous HTTP](http-async.md) — Non-blocking `HttpClient` requests up to `int.MaxValue` (~2 GiB) via `MaxResponseContentBufferSize`, binary `ByteArrayContent` (`GetBytesAsync`, `PostBytesAsync`, `PutBytesAsync`), timeouts, and cancellation.

## 5. Native services, security & databases

- [Native HTTP and HTTPS services](http-server.md) — `0.0.0.0` and IPv6 `kqueue`/`epoll` socket reactor (up to 65,536 slots), >8 MiB payloads (`MaxRequestBodyBytes` / `MaxResponseBodyBytes` up to `int.MaxValue`), incoming `Transfer-Encoding: chunked` requests, zero-buffering `HttpResponseStream` (`StartChunkedAsync`, `SendStreamAsync`, `SendFileAsync`), Multipart uploads, SSE (`HttpEventStream`), RFC 6455 WebSockets (`HttpWebSocket`), and OpenSSL 3 TLS listeners.
- [Routing HTTP requests](routing.md) — Path templates, literal precedence, parameter extraction, and handler dispatch with `CSharpX.Routing`.
- [Authentication, middleware and request logs](middleware.md) — Scoped HMAC/RSA JWT verification, fixed-window rate limiting, structured JSON logs, and header redaction.
- [Operating the OrdersApi service](service-operations.md) — TLS certificate rotation, health/metrics endpoints, read-only ingress checks, and graceful connection draining.
- [Native SQLite](sqlite.md) — Direct `System.Data.Sqlite` C bridge, WAL configuration, transactions, positional parameters, and prepared statement caching.
- [Native PostgreSQL pools and async queries](postgres.md) — Dynamic `libpq` 5 loading, connection pooling, asynchronous socket polling, cancellable pool leases, and transactions.

## 6. Formal verification & machine-checked proofs

- [Proving CSharpX contracts](proofs.md) — Writing `[Requires]`, `[Ensures]`, `[Invariant]`, and `[Decreases]` across scalars, value `struct`s (including struct-level `[Invariant]`), `Span<T>` bounds/slices, and `--bare-metal`, with Z3 counterexamples, Lean 4.24.0 proof certificates, and `--llvm` IR checks.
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
- [0.42 and RC.4 qualification results](quality-results.md) — Exact revisions, CI results, unsigned manifest digests and the [four remaining checks](quality-results.md#remaining-release-checks).
- [Release rehearsal](release-rehearsal.md) — Validate the tested SDKs, editor, upgrade, rollback, removal, signed downloads and independent trials.
- [Independent first-use trials](first-use-trials.md) — Evaluate first-time installation and diagnostic clarity across three OS families.
- [CSharpX release roadmap](roadmap.md) — Proposed 1.x contract, [0.38 baseline](roadmap.md#038-work-queue), current status, release criteria and public beta history.
- [Systems architecture plan (0.37–1.0)](systems-roadmap.md) — Original engineering targets for value types, ownership, bare metal, async, code generation, proofs and distribution.
- [Contributing to CSharpX](CONTRIBUTING.md) — Building, linting, running Rust and Python verification suites, LLDB/GDB debugging, and packaging SDK archives.
