# Memory management in CSharpX

CSharpX applications compile ahead of time through LLVM without a CLR.
The [proposed 1.x contract](stability.md#compatibility-boundary) covers
Managed and the documented Hybrid APIs. Freestanding and Kernel remain
previews. Check [migration from 0.37](stability.md#upgrading-from-037)
before using 0.42 ownership and worker transfer rules.

| Profile | Audience | Behavior and options |
| --- | --- | --- |
| `Managed` | C# application & web developers | Default profile (`<MemoryProfile>Managed</MemoryProfile>`). Per-task non-moving tracing collector owns strings, arrays, objects, and async continuations with zero cross-thread stop-the-world pauses. |
| `Hybrid` | High-throughput services combining managed code with deterministic off-GC buffers & arenas | Supported (`<MemoryProfile>Hybrid</MemoryProfile>` or `--memory-profile hybrid`). Provides `NativeMemory`, 64-byte-aligned `NativeBuffer<T>`, bump-allocated `NativeArena`, compile-time `[MustDispose]` linear RAII (`CSXX2034`/`CSXX2035`), and `O(1)` zero-copy cross-task `Move()`. |
| `Freestanding` | Hosted zero-GC CLI tools, libraries, and game/DSP loops | Supported (`<MemoryProfile>Freestanding</MemoryProfile>`, `--memory-profile freestanding`, or `--no-gc`). Rejects GC-dependent operations at compile time (`CSXX2031`) and links a standalone GC-free runtime (`runtime/freestanding.c` + `runtime/native_mem.c`). |
| `Kernel` | Bare-metal kernels, UEFI bootloaders, and embedded firmware | Supported (`<RuntimeProfile>Kernel</RuntimeProfile>`, `<MemoryProfile>Kernel</MemoryProfile>`, `--memory-profile kernel`, or `--bare-metal`). Enforces a strict zero-`libc` hardware subset (`CSXX2038`), links only `runtime/kernel.c` with zero OS/libc symbols, and supports `[LinkerSection]`, `[PanicHandler]`, and `NativeMemory.SetAllocator`. |

Select a profile in `.csxxproj` via `<MemoryProfile>Managed|Hybrid|Freestanding|Kernel</MemoryProfile>` (or `<RuntimeProfile>`), or override per invocation with `--memory-profile <managed|hybrid|freestanding|kernel>`, `--no-gc`, or `--bare-metal` on `csxx check`, `build`, `run`, `publish`, `test`, `prove`, and `emit-ir`.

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

## Hybrid native buffers, `NativeArena`, and `[MustDispose]` linear RAII

Use `System.Buffers.NativeBuffer<T>` and `System.Buffers.NativeArena` for deterministic off-GC memory:

- `NativeBuffer<T>` uses a checked generation. Allocate with `using var buf = NativeBuffer<int>.Allocate(length);`, borrow a span and hand off a new generation with `buf.Move()`. Buffer handles can be copied. After a move, checking `IsDisposed` on the old generation returns true. Access through that generation raises `ObjectDisposedException`.
- `NativeArena.Create(65536)` allocates a region. Use `arena.AllocSpan<MyStruct>(count)` to borrow storage. A reset rewinds its blocks. Only use fresh borrows after `Reset()`. `Move()` transfers the region without copying its blocks.
- `NativeArena` and user-defined `[System.MustDispose]` structs have additional compile-time rules. Assign a result to an owner and dispose it or transfer it by value on every normal exit and explicit throw. A missing cleanup reports `CSXX2034`. Use after transfer and manual double disposal report `CSXX2035`. Use `using` or `finally` to cover implicit runtime faults as well. Within a `using` scope call `.Move()` to transfer a resource. The generated cleanup runs on the old handle, so a custom resource must make disposal after transfer harmless.
- The compiler rejects returning a native view and using a local view after a visible move, disposal or arena reset (`CSXX2028`). Copies, slices and branch joins retain their possible owners. Keep the owner alive throughout any call that borrows it. The local analysis cannot infer arbitrary aliasing or mutations hidden in other methods, unmanaged code or raw pointers.
- [Native channel writes](channels.md#native-ownership) and [direct worker arguments](tasks.md#native-task-results) consume the submitted handle, including on cancellation or admission failure. Read each result once and dispose it.
- **Pluggable `NativeMemory`**: `System.Runtime.InteropServices.NativeMemory` provides `Alloc`, `AllocZeroed`, `AlignedAlloc`, `Free`, `AlignedFree`, `Clear`, `Fill`, `Copy`, and **`NativeMemory.SetAllocator(&MyAlloc, &MyFree)`** to route native allocations through a custom `[UnmanagedCallersOnly]` allocator.

## Freestanding (`--no-gc`) and zero-`libc` Kernel (`--bare-metal`) profiles

In `Freestanding` (`--no-gc`) mode, the compiler enforces a strict GC-free subset (`CSXX2031`) and links only `runtime/freestanding.c` + `runtime/native_mem.c` with zero `csxx_gc_*` collector symbols:

- Supported: all scalar primitives, `decimal`, `enum`, `T?`, **`Option<T>` and `Result<T, TError>`** (with exhaustive `switch` `CSXX2036` for typed zero-GC error propagation), `struct` / `readonly struct` / `record struct` / `ref struct` (including **`struct : IInterface` and `static abstract` generics**), `[InlineArray(N)]`, `[StructLayout(LayoutKind.Explicit)]`, `Volatile`, `Vector128<T>` / `Vector256<T>` SIMD, `Span<T>` / `ReadOnlySpan<T>` over `stackalloc` and `NativeBuffer<T>` / `NativeArena`, `[MustDispose]`, `NativeMemory`, `unsafe` pointers, C FFI & COM Interop, `BinaryPrimitives`, `XxHash32`, `Utf8Parser`, `Console.Write`/`WriteLine` of string literals and scalars, and `[Requires]`/`[Ensures]`/`[Invariant]` formal contracts.
- Rejected (`CSXX2031`): instantiable `class` / `record` class declarations, managed `T[]` / `T[,]` arrays, `async` / `Task`, `throw` / `try-catch` of managed exceptions, heap closures/delegates, and runtime heap string concatenation.

In **`Kernel` (`--bare-metal`)** mode (`<RuntimeProfile>Kernel</RuntimeProfile>`), CSharpX goes one step further for OS kernels, hypervisors, UEFI applications, and microcontrollers:

- Rejects hosted `libc` / OS dependencies (`Console`, `NativeBuffer`, `DllImport` to dynamic OS libraries) at compile time with `CSXX2038` and links only the freestanding `runtime/kernel.c` core (`memcpy`/`memmove`/`memset` + hardware trap intrinsics) with **zero `libc` imports**.
- Pair with bare-metal or UEFI targets (`--target aarch64-unknown-none`, `x86_64-unknown-none`, `riscv64gc-unknown-none-elf`, `x86_64-unknown-uefi`), custom linker scripts (`--linker-script kernel.ld` or `<LinkerScript>`), `[LinkerSection(".text.boot")]` symbol placement, and a custom `[PanicHandler]` static method called on bounds or arithmetic traps.
