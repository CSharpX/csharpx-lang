# Memory management in CSharpX

All CSharpX 0.35 public beta applications use the hosted native runtime. LLVM compiles the program ahead of time. The runtime supplies a tracing collector without a CLR.

| Profile | Audience | 0.35 beta status |
| --- | --- | --- |
| Managed | C# application developers | Default profile (`<MemoryProfile>Managed</MemoryProfile>`). Per-task non-moving tracing collector owns strings, arrays, objects and async continuations. |
| Hybrid | Applications combining managed code with deterministic off-GC native buffers | Supported (`<MemoryProfile>Hybrid</MemoryProfile>` or `--memory-profile hybrid`). Provides `NativeMemory` and 64-byte-aligned generational `NativeBuffer<T>` with `using` RAII cleanup, scoped `Span<T>` escape diagnostics and O(1) zero-copy cross-task `Move()`. |
| Freestanding | Embedded, bare-metal and zero-GC native tools | Supported (`<MemoryProfile>Freestanding</MemoryProfile>`, `--memory-profile freestanding`, or `--no-gc`). Rejects GC-dependent operations at compile time (`CSXX2031`) and links a standalone GC-free runtime (`runtime/freestanding.c`) with zero hosted collector symbols. |

Select a profile in `.csxxproj` via `<MemoryProfile>Managed|Hybrid|Freestanding</MemoryProfile>`, or override per invocation with `--memory-profile <managed|hybrid|freestanding>` or `--no-gc` on `csxx check`, `build`, `run`, `publish`, `test` and `emit-ir`.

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

## Hybrid native buffers and zero-copy cross-task ownership

Use `System.Buffers.NativeBuffer<T>` for deterministic off-GC scalar buffers (`bool`, `char`, `sbyte`, `byte`, `short`, `ushort`, `int`, `uint`, `long`, `ulong`, `float`, `double`, `decimal`) with 64-byte alignment:

- Allocate with `using var buf = NativeBuffer<int>.Allocate(length);` (zero-initialized) or `AllocateUninitialized(length)`.
- Borrow zero-copy views with `buf.AsSpan()` or `buf.AsReadOnlySpan()`. The compiler enforces the same scoped escape and `await`-boundary diagnostics (`CSXX2028`) as `stackalloc` views.
- Transfer exclusive ownership across `Task.Run`, `async` methods, or `Channel<NativeBuffer<T>>` in O(1) without copying bytes or creating GC roots via `var moved = buf.Move();`. Moving atomically advances the slot generation so stale handles immediately report `IsDisposed == true`, trap with `ObjectDisposedException` on access, and safely no-op when an outer `using` scope exits.
- For low-level unmanaged pointers in `unsafe` code, use `System.Runtime.InteropServices.NativeMemory` (`Alloc`, `AllocZeroed`, `AlignedAlloc`, `Free`, `AlignedFree`, `Clear`, `Fill`, `Copy`).

## Freestanding (`--no-gc`) profile

In `Freestanding` mode, the compiler enforces a strict GC-free subset (`CSXX2031`) and links only `runtime/freestanding.c` + `runtime/native_mem.c` with zero `csxx_gc_*` collector symbols:

- Supported: all scalar primitives, `decimal`, `enum`, `T?` (`Nullable<T>`), `struct` / `readonly struct` / `record struct` (including value-type generics, `with`, equality and deconstruction), `const` and `static` value fields with static constructors, `Span<T>` / `ReadOnlySpan<T>` over `stackalloc` and `NativeBuffer<T>`, `using var buf = NativeBuffer<T>.Allocate(...)` deterministic cleanup, `NativeMemory`, `unsafe` pointers, C FFI (`[DllImport]` and `[UnmanagedCallersOnly]`), `BinaryPrimitives`, `XxHash32`, `Utf8Parser`, `Console.Write`/`WriteLine` of string literals and scalars, and `[Requires]`/`[Ensures]` formal contracts.
- Rejected (`CSXX2031`): instantiable `class` / `record` class / `interface` declarations, managed `T[]` / `T[,]` arrays (including `Main(string[] args)`), `async` / `Task`, `throw` / `try-catch` of managed exceptions, closures/delegates, and runtime heap string concatenation or managed I/O collections.
