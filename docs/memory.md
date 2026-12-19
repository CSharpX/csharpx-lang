# Memory management in CSharpX

All CSharpX 0.33 development applications use the hosted native runtime. LLVM compiles the program ahead of time. The runtime supplies a tracing collector without a CLR.

| Profile | Audience | 0.33 development status |
| --- | --- | --- |
| Managed | C# application developers | Default and only runtime profile. The collector owns strings, arrays, objects and other managed allocations. |
| Hybrid | Applications that need explicit control of native buffers | Design target. Scoped pointers and linked C code work today. A general native allocator, lifetime rules and cross-task transfer of native buffers remain open. |
| Freestanding | Embedded and low-level systems | Design target. There is no GC-free mode, bare-metal startup or freestanding library yet. |

These names describe a roadmap. There is no project switch to select a different collector or disable GC. A Release build still includes the runtime.

See [managed heap profiles](gc-profile.md) for per-heap reuse limits,
trimming before a wait and the bounded summary format. Check [process
resources](backend-stability.md) independently of heap accounting.

## What to use today

Use ordinary managed values for application code. Use `using` for deterministic cleanup of streams and database connections. The collector cannot guarantee when external resources will close. In a hot loop, reuse a `byte[]` buffer where possible. Both [span types](byte-views.md) keep the array alive and slice it without copying bytes. Use `Span<byte>` for writes and `ReadOnlySpan<byte>` for reads. Writes through another alias remain visible. See [streams](streams.md) and [SQLite](sqlite.md).

For data that must survive suspension, store a [`Memory<byte>` or `ReadOnlyMemory<byte>`](byte-memory.md). Rent with `MemoryPool<byte>.Shared.Rent(size)` for a disposable owner. [LeasedCopy](../examples/LeasedCopy/README.md) shows how to keep one rental alive for the full copy and verification.

The same borrowing rules apply to the other seven supported scalar element types. A stack allocation counts against the method budget by byte size, including the element width. [Utf8Fields](../examples/Utf8Fields/README.md) parses directly from a byte array into a stack-allocated integer span.

For small synchronous scratch buffers, use `Span<byte> work = stackalloc byte[256];` outside loops and initialize the bytes before reading them. The compiler bounds each site and the combined stack buffers in one method. A view cannot survive a suspension or move into a worker. Copy results to an owned array when necessary. See [PacketEditor](../examples/PacketEditor/README.md) and the [native ABI guide](native-abi.md).

For a short-lived scalar pointer, see [Memory](../examples/Memory/Program.csxx). For a statically linked C function, see [Native](../examples/Native/Program.csxx). An `unsafe` block does not turn off collection. Native code owns the storage it allocates. Keep allocation and release paired inside C and never retain a borrowed pointer after its permitted lifetime.

## Measuring collection

For per-task counters and structured events, see [managed heap profiles](gc-profile.md).
Set `CSXX_GC_PROFILE` to a fresh output path for a diagnostic run. Keep it unset for timings.

Each active task has an isolated heap. Its roots follow its continuation, and the owner adopts completed results under the [task transfer rules](tasks.md). The collector does not scan another running worker's stack. Shared captures have separate storage and synchronization rules.

Run `CSXX_GC_STATS=1 csxx run examples/Async --release` on Unix to print collection counts and peak managed bytes for the initial heap. Worker peaks, native allocations and process RSS are separate measurements. Use `CSXX_GC_STRESS=1` for correctness testing. It requests collection at the next safepoint after each allocation. See [performance](performance.md) for the task workload and [soak testing](soak.md) for long-running checks.

## Conditions for new profiles

Hybrid needs checked allocation sizes, a defined ownership and release protocol across exceptions and suspension, and diagnostics for unsafe escapes. Freestanding needs a target ABI, startup and allocation contracts, a restricted library and diagnostics for operations that require the collector. A test must inspect and run a linked program without hosted GC dependencies before such a profile is advertised.
