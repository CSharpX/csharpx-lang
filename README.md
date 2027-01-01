# CSharpX

**CSharpX — The familiarity of C#, the control of a systems language.**

[![CI](https://github.com/CSharpX/csharpx-lang/actions/workflows/ci.yml/badge.svg)](https://github.com/CSharpX/csharpx-lang/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Website](https://csharpx.org/) · [Downloads](https://csharpx.org/download/) · [Docs index](docs/README.md) · [Language guide](docs/language.md) · [C# compatibility](docs/compatibility.md) · [Formal proofs](docs/proofs.md) · [Compiler design](docs/design.md) · [Benchmarks](benchmarks/workload-vector/throughput.md) · [Roadmap](docs/roadmap.md) · [VS Code and LSP](editors/vscode/README.md) · [Contributing](docs/CONTRIBUTING.md)

CSharpX is a native systems programming language with C# 14 syntax (currently in public beta). Its Rust compiler, `csxx`, parses and type-checks `.csxx` source files, lowers them to a typed HIR, and emits textual LLVM IR directly. Clang compiles and links standalone native executables with a compact embedded C runtime — with **no .NET SDK, CLR, CIL, or JIT**.

**Public SDK** [0.37.0-beta.1](https://csharpx.org/download/) ·
**Development** [0.42.0-beta.1](#development-build-through-042) ·
**Internal rehearsal** [1.0.0-rc.4](https://csharpx.org/releases/#rc-4)

## Accelerator experiment

This branch adds a [CSharpX TorchSharp subset and CUDA-style kernels](docs/gpu.md).
After a local build, run `target/debug/csxx run examples/TorchMatmul --release`.
Train a small linear model with `target/debug/csxx run examples/TorchTrain --release`.
Use `target/debug/csxx gpu plan examples/GpuTile --backend ascend-a2` to inspect
the compiler's vector buffer assignments for a fused elementwise expression.
The same host program can select `csxx gpu run examples/TorchMatmul --backend nvidia --release`
or `--backend ascend` for Ascend 950. See the guide for Atlas A2/A3 and
CPU reference execution, hardware requirements and compatibility limits.
Review the [API inventory](docs/gpu-api.md), [compiler tasks](docs/gpu-compiler-tasks.md)
and [implementation notes](docs/gpu-compiler-next.md) for outstanding gaps and source changes.
The [hardware validation guide](docs/gpu-broadcast-validation.md#reproduce-on-both-hardware-families)
lists the commands and expected results for NVIDIA and Ascend.

## Capabilities at a glance

| Pillar | What CSharpX provides | Guides |
| --- | --- | --- |
| **Direct LLVM, `.csxxlib`, LTO/PGO & 14-target AOT** | Ahead-of-time compilation from `.csxx` to LLVM IR (`-O2` in Release), standalone host binaries (`~50–150 KiB` stripped), preview `.csxxlib` source and bitcode bundles, `--lto=thin\|full`, `--pgo-generate`/`--pgo-use`, `--sanitize=address\|thread\|undefined`, coverage-guided `csxx fuzz`, cross-compilation across Linux/macOS/Windows x64 & ARM64, `wasm32`, WASI, iOS, Android, bare-metal (`aarch64`/`x86_64`/`riscv64`) & UEFI (`x86_64-unknown-uefi`), managed stack traces, and full DWARF / Windows CodeView PDB symbols. | [Compiler design](docs/design.md) · [Incremental & `.csxxlib`](docs/incremental-builds.md) · [Codegen 0.33](docs/codegen33.md) |
| **Expanded C# 14/15, zero-cost traits & BCL** | Constrained generic calls on `struct : IInterface` & C# 11 `static abstract`/`static virtual` monomorphization, class interface dispatch, stack sum types `Option<T>` & `Result<T, TError>` with exhaustive `switch` (`CSXX2036`), `yield return` iterators, `<SourceGenerator>` (`.csxx` & WASI `.wasm`), `[JsonSerializable]` `JsonSerializerContext`, pure `const` functions, generic positional `record` classes & `record struct`s, `T?`, `decimal`, `ImmutableArray<T>`, `PriorityQueue`, `Regex`, and fused LINQ. | [Language guide](docs/language.md) · [Compatibility](docs/compatibility.md) · [JSON & contexts](docs/json.md) |
| **Generalized spans, `ref struct` & SIMD** | Generalized `Span<T>` and `ReadOnlySpan<T>` over scalars and arbitrary `struct`s, user-defined `ref struct` views with Roslyn two-level `scoped` escape analysis, `[StructLayout(LayoutKind.Explicit)]`/`[FieldOffset]`, `[InlineArray(N)]`, `unsafe fixed`, `Volatile`, hardware `Vector128<T>`/`Vector256<T>` (`Sse2`, `Avx2`, `AdvSimd`), `MemoryPool<byte>.Shared`, inline UTF-8 `TryParse`, full LE/BE `BinaryPrimitives`, `XxHash32`, and guarded bounds-check elimination. | [Spans & `ref struct`](docs/byte-views.md) · [UTF-8 parsing](docs/utf8-parsing.md) · [Bounds checks](docs/bounds-checks.md) |
| **4 memory profiles, linear RAII & async** | Choose `Managed` (per-thread nonmoving GC with **zero cross-thread stop-the-world pauses**), `Hybrid` (`NativeBuffer<T>`, `NativeArena`, `[MustDispose]` compile-time linear RAII `CSXX2034`/`CSXX2035` & `O(1)` `Move()`), `Freestanding` (`--no-gc`), or zero-`libc` `Kernel` (`--bare-metal` with `[LinkerSection]`, `[PanicHandler]`, `NativeMemory.SetAllocator`); inline `ValueTask<T>` completion, caller-frame coroutine fusion, `IAsyncEnumerable<T>` (`await foreach`), and zero-copy `Task.RunScoped`. | [Memory profiles](docs/memory.md) · [Native tasks](docs/tasks.md) · [GC pause tuning](docs/gc-pause.md) |
| **Formal verification (`csxx prove`)** | Opt-in `[Requires]`, `[Ensures]`, `[Invariant]`, and `[Decreases]` contracts verified by Z3 over scalars, value `struct`s (including struct-level `[Invariant]`), `Span<T>`/`ReadOnlySpan<T>` bounds & non-aliasing slices, and `--bare-metal` `Kernel` code; replayable Lean 4.24.0 proof certificates, LLVM IR call checks, closed Linux x86-64 ELF binary proofs, and 260+ machine-checked runtime theorems. | [Contract proofs](docs/proofs.md) · [Closed ELF proofs](docs/closed-programs.md) · [Formal models](formal/README.md) |
| **OS systems, COM, FFI & >8 MiB streaming Web** | Raw TCP/UDP/`AF_UNIX` `System.Net.Sockets`, `System.IO.Pipes`, streaming `Process.Start`, `MemoryMappedFile`, Win32 `Registry`, Native AOT COM Interop (`[ComImport]` & `new IComInterface()`), C FFI 2.0 (`SetLastError = true`, `[UnmanagedCallersOnly]`, `Marshal`), `kqueue`/`epoll` HTTP/1.1 & OpenSSL 3 HTTPS/SSE/WebSockets with **up to 2 GiB (`int.MaxValue`) payloads, incoming chunked uploads, and zero-buffering `HttpResponseStream` / `SendFileAsync`**, SQLite WAL, and async `libpq` PostgreSQL. | [Native ABI & COM](docs/native-abi.md) · [HTTP & streaming](docs/http-server.md) · [SQLite](docs/sqlite.md) · [PostgreSQL](docs/postgres.md) |

---

## Start in two commands

Install the verified [0.37.0 public beta](https://github.com/CSharpX/csharpx-lang/releases/tag/v0.37.0-beta.1) once (or [build from source](#build-from-source)), then run these commands in a writable folder:

```sh
csxx new console -o HelloWorld
csxx run HelloWorld
```

```text
Hello, World!
```

You can also run a single `.csxx` file directly without creating a project file:

```csharp
using System;

double[] samples = [3, 4];
double sum = 0;
foreach (double x in samples)
{
    sum += x * x;
}
Console.WriteLine($"Distance: {Math.Sqrt(sum)}");
```

Save this as `Distance.csxx` and run `csxx run Distance.csxx` to print `Distance: 5`.

### macOS · Homebrew

```sh
brew install csharpx/tap/csharpx
```

The [CSharpX tap](https://github.com/CSharpX/homebrew-tap) supports Apple Silicon and Intel macOS with the Xcode Command Line Tools. Use the full formula name above for installation and upgrades. If you prefer `brew install csharpx`, [configure the tap and review formula trust](https://github.com/CSharpX/homebrew-tap#readme) first.

### Windows x64 · PowerShell & WinGet

Download the [PowerShell installer](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/install.ps1) in an empty directory. Passing `-WithLLVM` installs a private LLVM-MinGW toolchain alongside the SDK:

```powershell
Invoke-WebRequest -UseBasicParsing https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/install.ps1 -OutFile install.ps1
.\install.ps1 -WithLLVM
```

Developers who already have LLVM, Visual Studio C++ Build Tools, and the Windows SDK can omit `-WithLLVM` inside Developer PowerShell, or install via WinGet using the [v0.37.0-beta.1 WinGet manifest bundle](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-winget-0.37.0-beta.1.zip) (see [packaging/README.md](packaging/README.md)).

### Ubuntu 24.04 x64 · Shell

Run in an empty directory. The optional `--with-tools` flag invokes `sudo apt-get` to install Clang, build tools, `unzip`, `libcurl`, and SQLite development headers:

```sh
curl -fsSLO https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/install.sh
sh install.sh --with-tools
export PATH="$HOME/.csharpx/bin:$PATH"
```

The [shell installer](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/install.sh) also runs on macOS with `sh install.sh`. Both installers verify the SDK archive SHA-256 digest and test native linking. Rust and Cargo are only needed when building the `csxx` compiler from source.

### Cross-platform · Python `pip` & `uv`

Self-contained PEP 427 binary wheels bundling `csxx` are attached to the release for [macOS ARM64](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1-py3-none-macosx_11_0_arm64.whl), [macOS Intel](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1-py3-none-macosx_10_15_x86_64.whl), [Linux x64](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1-py3-none-manylinux_2_35_x86_64.whl), and [Windows x64](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1-py3-none-win_amd64.whl) (plus [source package](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1.tar.gz)):

```sh
# Example on Apple Silicon macOS (or pass the matching platform .whl URL above):
pip install https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1-py3-none-macosx_11_0_arm64.whl
```

### Downloads and host prerequisites

[Website](https://csharpx.org/) · [Prebuilt SDKs](https://github.com/CSharpX/csharpx-lang/releases/tag/v0.37.0-beta.1) · [VS Code extension](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0.vsix) · [Checksums](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/SHA256SUMS) · [Offline install, PATH and removal](docs/install.md)

Run `csxx doctor` (or `csxx doctor --json`) to verify native compilation and linking. Native builds require Clang 15+ with system headers and a host linker; `csxx fmt` uses `clang-format` (configurable via `CSXX_CLANG` and `CSXX_CLANG_FORMAT`). Run the examples below from a repository checkout or an extracted SDK copy. With Homebrew, copy `$(brew --prefix csharpx)/libexec/examples` into a writable directory first.

---

## Development build through 0.42

[Build from source](#build-from-source) to try 0.42. Libraries keep their
build settings, immutable arrays snapshot their inputs, async faults
surface at `await` and native task results have a single owner. See the
[migration guide](docs/stability.md#upgrading-from-037) for changes since 0.37.

The [0.42 and RC.4 qualification report](docs/quality-results.md) covers
Linux x64, Windows x64 and both Mac architectures. The [four-host upgrade
and rollback](https://github.com/CSharpX/csharpx-lang/actions/runs/52320718785)
passed. Each build met **21 of 25** release checks. Both remain unsigned.
See the [open checks](docs/quality-results.md#remaining-release-checks) and
[1.0 criteria](docs/roadmap.md#release-decision) before planning a rollout.

## What's new in 0.30–0.37

### Rust-grade systems capabilities, >8 MiB chunked HTTP streaming, bare-metal Kernel & SIMD, inline async results, and ThinLTO / fuzzing in 0.37

- **Production >8 MiB HTTP payloads & zero-buffering chunked streaming**: Removed the hard 8 MiB HTTP ceiling across [`HttpListener`](docs/http-server.md) and [`HttpClient`](docs/http-async.md). `MaxRequestBodyBytes`, `MaxResponseBodyBytes`, and `HttpClient.MaxResponseContentBufferSize` now scale up to `int.MaxValue` (~2 GiB), `HttpListener` accepts incoming `Transfer-Encoding: chunked` request streams, `HttpResponseStream` (`StartChunked[Async]`, `StartStream[Async]`, `SendStream[Async]`, `SendFile[Async]`) streams arbitrary gigabyte payloads in 64 KiB chunks over HTTP and OpenSSL 3 HTTPS without buffering in memory, and `HttpClient` adds `ByteArrayContent`, `GetBytes[Async]`, `PostBytesAsync`, and `PutBytesAsync`.
- **Zero-cost value traits, stack sum types & linear RAII**: `struct`, `readonly struct`, and `record struct` implement interfaces with zero boxing via constrained generic calls (`where T : struct, IInterface`) and support C# 11 `static abstract` / `static virtual` interface members. Assigning a struct to an interface variable reports `CSXX2003`. Added stack-allocated `Option<T>` and `Result<T, TError>` with exhaustive `switch` checking (`CSXX2036`), generalized `Span<T>` / `ReadOnlySpan<T>` over arbitrary `struct`s, user-defined `ref struct` views with Roslyn two-level `scoped` escape analysis, and compile-time `[MustDispose]` linear RAII ownership tracking (`CSXX2034` / `CSXX2035`).
- **Zero-`libc` `Kernel` (`--bare-metal`) profile, hardware layout & SIMD**: Added a fourth runtime profile (`<RuntimeProfile>Kernel</RuntimeProfile>` or `--bare-metal`) linking zero `libc`/OS symbols across bare-metal (`aarch64-unknown-none`, `x86_64-unknown-none`, `riscv64gc-unknown-none-elf`) and UEFI (`x86_64-unknown-uefi`) targets with `--linker-script`, `[LinkerSection]`, `[PanicHandler]`, and pluggable `NativeMemory.SetAllocator`. Added `[StructLayout(LayoutKind.Explicit, Pack, Size)]` with `[FieldOffset]`, `[InlineArray(N)]`, `unsafe fixed`, `System.Threading.Volatile`, and LLVM-lowered `Vector128<T>` / `Vector256<T>` SIMD intrinsics (`Sse2`, `Avx2`, `AdvSimd` with `--cpu` / `<TargetCpu>`).
- **Inline async results, iterators, worker borrows & Source Generators**: Added `ValueTask` / `ValueTask<T>`, non-escaping caller-frame coroutine fusion, `yield return` / `yield break` iterators, `IAsyncEnumerable<T>` (`await foreach`), `ImmutableArray<T>`, `NativeArena` bump allocation with `O(1)` `Move()`, structured `Task.RunScoped` worker borrows, deterministic `<SourceGenerator>` modules (`.csxx` & sandboxed `wasm32-wasip1`), `[JsonSerializable]` `JsonSerializerContext`, and compile-time pure `const` helper evaluation.
- **Modular `.csxxlib`, ThinLTO/PGO, sanitizers, `csxx fuzz`, LSP & proofs**: Upgraded incremental HIR caching to survive declaration reordering and line shifts, added preview `.csxxlib` source and bitcode bundles (`--emit-csxxlib` & `<CsxxLibReference>`), `--lto=thin|full`, `--pgo-generate`/`--pgo-use`, `--sanitize=address|thread|undefined`, built-in coverage-guided `csxx fuzz` (`[FuzzTarget]`), LSP Semantic Tokens, Inlay Hints, and Quick-Fix Code Actions, and extended `csxx prove` to value `struct`s, struct `[Invariant]`, `Span<T>` bounds/aliasing, and `--bare-metal`.

### Native OS systems, 3 memory profiles, Native AOT COM Interop, and C# 14 / BCL expansion in 0.36

- **Cross-platform OS & systems programming**: Target- and profile-aware C# conditional compilation (`#define`, `#undef`, `#if`, `#elif`, `#else`, `#endif`, `#region`, `#error`, `#warning`, `<DefineConstants>`), `OperatingSystem` & `RuntimeInformation`, `[DllImport(..., SetLastError = true)]` with `Marshal.GetLastPInvokeError()` / `GetLastWin32Error()`, raw `System.Net.Sockets` (`Socket`, IPv4/IPv6 TCP, UDP, `AF_UNIX`, zero-copy `Span<byte>`, `NetworkStream`, `TcpClient`, `TcpListener`, `UdpClient`), cross-platform `System.IO.Pipes` (`NamedPipeServerStream`, `NamedPipeClientStream`), interactive streaming `Process.Start` (`stdin`/`stdout`/`stderr` pipes, `WaitForExit(ms)`, `WaitForExitAsync`, `Kill`), zero-copy `MemoryMappedFile` (`AsSpan()`, `AsPointer()`, file & named shared memory), `FileInfo`/symlinks/hardlinks/`UnixFileMode`/`FileStream.Lock`, and Windows `Microsoft.Win32.Registry`.
- **Three memory profiles (`Managed`, `Hybrid`, `Freestanding --no-gc`)**: Configure `<MemoryProfile>Managed|Hybrid|Freestanding</MemoryProfile>` or `--memory-profile` / `--no-gc`. `Hybrid` adds 64-byte-aligned generational `NativeBuffer<T>` with deterministic `using` disposal, zero-copy cross-task `Move()`, and `NativeMemory`; `Freestanding` enforces a compile-time GC-free subset (`CSXX2031`) and links a standalone zero-GC runtime.
- **Native AOT Windows COM Interop & BCL mega-pack**: Zero-reflection LLVM vtable COM interop (`[ComImport]`, `[Guid]`, `[InterfaceType]`, `[CoClass(typeof(T))]`, direct **`new IMyComInterface()`**, `QueryInterface` casts/`as`, `[PreserveSig]`, `LPWStr`/`BStr`/`VariantBool`, `COMException`, deterministic `using` `Release()`), plus `const`, `static T()`, `: this(...)`, `in`/`params`/optional parameters, raw strings `"""..."""`, target-typed `new(...)`, collection expressions, `Random.Shared`, `MathF`, `BitConverter`, `Convert`, `BitOperations`, `Path`/`Directory`, and `Queue<T>`/`Stack<T>`/`PriorityQueue<TElement, TPriority>`.

### Production systems, web, FFI, and multi-target expansion in 0.34–0.35

- **Managed stack traces & source debugging**: Exceptions carry full managed call chains (`Exception.StackTrace`, `Exception.ToString()`, and `CSXX_STACK_TRACE=1`) stitched across `async`/`await` worker hops, paired with full local-variable DWARF metadata (`.dSYM` on macOS) and Windows CodeView `.pdb` symbols in Debug builds.
- **Everyday C# 14 & standard library**: Added nullable value types `T?`, 128-bit financial `decimal`, `char` / `sbyte` / `short` / `ushort`, `struct` constructors and methods, instance `async` methods, deep-immutable `record` message passing over `Channel<T>` and concurrent queues, plus [`HashSet<T>`, `StringBuilder`, `TimeSpan` / `DateTimeOffset` / `Guid`, `Regex`, `Environment`, and `Process`](docs/language.md).
- **C FFI 2.0**: [`[DllImport]`, `NativeLibrary`, and `Marshal`](docs/native-abi.md) support `IntPtr` / `UIntPtr`, `void*` / `T*` pointers with `->`, target-aware struct-by-value C ABI lowering (AAPCS64, SysV x86-64, Win64, Wasm32), `[UnmanagedCallersOnly]` C callbacks with GC root bridging, and dynamic library loading (`dlopen` / `LoadLibraryW`).
- **Cloud-Native Web Server 2.0**: [`HttpServer`](docs/http-server.md) binds explicit IPv4 (`0.0.0.0`) and IPv6 (`::`, `::1`) addresses on a `kqueue` / `epoll` reactor scaling up to `65,536` slots, adding binary `RawBody` / `CloseBytesAsync`, `ParseMultipart()`, automatic URL and typed query decoding, real-time SSE (`HttpEventStream`), and RFC 6455 WebSockets (`HttpWebSocket`).
- **10-target cross-compilation & WebAssembly**: `csxx build --target <triple>` and `csxx emit-ir --target <triple>` target Linux, macOS, and Windows (`x86_64` and `aarch64`), freestanding `wasm32-unknown-unknown`, `wasm32-wasip1`, `aarch64-apple-ios`, and `aarch64-linux-android`.
- **SemVer lockfiles & large-project LSP**: [`csxx restore`](docs/packages.md) resolves transitive SemVer ranges into deterministic `csxx.lock` manifests (`--locked` in CI), while the [VS Code extension and LSP server](editors/vscode/README.md) add debounced live type-checking, Find References, and cross-file Rename.

### Zero-copy spans, UTF-8 parsing, and Rust-parity throughput

- **Scalar spans and binary primitives**: [`Span<T>` and `ReadOnlySpan<T>`](docs/byte-views.md) support eight scalar element types (`byte`, `bool`, `int`, `uint`, `long`, `ulong`, `float`, `double`), bounded `stackalloc`, [`IndexOfAnyInRange`, `XxHash32.HashToUInt32`](docs/byte-views.md#searching-and-parsing-byte-spans), and [`BinaryPrimitives.ReadUInt64LittleEndian`](docs/byte-views.md#reading-a-little-endian-word).
- **Direct UTF-8 integer decoding**: [`Utf8Parser.TryParse` and span `T.Parse` / `T.TryParse`](docs/utf8-parsing.md) decode ASCII decimal fields directly from borrowed byte slices, combining an inline 1–9 digit LLVM fast path with an 8-byte SWAR prefix check on private buffers.
- **Compiler & text I/O optimizations**: Guarded vector/span/struct [bounds-check elimination](docs/bounds-checks.md), [small-helper and span-scanner inlining](docs/codegen32.md), [call-graph attribute refinement](docs/codegen33.md), non-escaping `Split` view reuse, and word-at-a-time ASCII validation in single-threaded stream readers bring million-row [serial and 8-worker log aggregation](benchmarks/workload-vector/throughput.md) to parity with `-O2` Rust.

```sh
target/release/csxx run examples/ByteSearch --release
target/release/csxx run examples/Utf8Fields --release
target/release/csxx run examples/BatchTotals --release
target/release/csxx run examples/ParcelDesk --release
target/release/csxx build examples/ParcelDesk --release --print-path
```

- [ByteSearch](examples/ByteSearch/README.md) locates control delimiters in a UTF-8 log record via `IndexOfAnyInRange` and hashes the borrowed route slice with `XxHash32`.
- [Utf8Fields](examples/Utf8Fields/README.md) parses signed CSV stock movements directly into `stackalloc int[16]` without intermediate strings and prints a net delta of `140`.
- [BatchTotals](examples/BatchTotals/README.md) streams JSON Lines through a bounded `BlockingCollection<string>`, matches positional records, and formats totals with invariant `N2` (`1,595.50 kg, 1 rejected`).
- [ParcelDesk](examples/ParcelDesk/README.md) routes shipments with nested property patterns and flags incomplete addresses for review. Follow the [first-run guide](docs/first-run.md) to launch compiled binaries outside their project folder or inspect `--json` build metadata.

### Formal contracts and machine-checked proofs (`csxx prove`)

With Z3 on `PATH`, `csxx prove` checks `[Requires]`, `[Ensures]`, `[Invariant]`, and `[Decreases]` attributes across all inputs in the supported scalar subset. Passing `--prove` to `csxx build` gates native code generation on every contract succeeding:

```sh
target/release/csxx prove examples/VerifiedArithmetic
target/release/csxx build examples/VerifiedArithmetic --release --prove
```

Add `--lean` and `--llvm` to export and replay independent Lean 4.24.0 proof certificates alongside LLVM IR call checks, or add `--elf` on [VerifiedDispatch](examples/VerifiedDispatch/README.md) to verify all six methods and the exact instruction bytes of a closed Linux x86-64 ELF binary:

```sh
target/release/csxx build examples/VerifiedDispatch --release --prove --elf --deny-overflow --timeout-ms 60000 --emit dispatch-proof
```

See the [contract proof guide](docs/proofs.md), [closed-program ELF proofs](docs/closed-programs.md), and the [260+ Lean 4 theorems](formal/README.md) modeling byte search, packed decimal prefixes, open-addressed dictionary probing, task publication, cancellation, heap transfer, GC pause bounds, and the StoreApi durable commit batch protocol.

### Records, Roslyn compatibility, and runtime tuning

- **Positional records & pattern matching**: Generic positional `record` classes and `readonly record struct`s support `with` expressions, delegating constructors, fields, custom value equality, deconstruction, and [nested JSON serialization](docs/json.md#positional-records).
- **Differential Roslyn corpus**: The [345-case compatibility suite](tests/compatibility/README.md) checks matching runtime output and shared compiler rejections against Roslyn; see the [compatibility matrix](docs/compatibility.md) for exact C# 14 subset boundaries.
- **Runtime & service experiments**: [Per-heap GC pause feedback and worker array reuse](docs/gc-pause.md) and [StoreApi writer queue draining](docs/latency.md#testing-queue-draining-in-034) are opt-in policies backed by [Lean invariants](formal/README.md) and paired [arrival benchmarks](benchmarks/store-arrivals/README.md).

---

## Tour of example projects

Every directory under [`examples/`](examples/) is a self-contained `.csxxproj` verified in CI. Run them with `csxx` on `PATH` or `target/release/csxx` from the repository root.

### Records, pattern matching, LINQ, and CLI apps

- **[StockLedger](examples/StockLedger/README.md)** — Uses [positional record classes](docs/language.md#positional-record-classes) as dictionary keys and a [`readonly record struct`](docs/language.md#positional-record-structs) for balances updated via `with`:
  ```sh
  csxx run examples/StockLedger --release -- --json 5
  ```
  Prints `{"Sku":"M8","Accepted":true,"OnHand":17,"Reserved":7,"Available":10}`.
- **[InvoiceJournal](examples/InvoiceJournal/README.md)** — Streams nested invoice records over a JSON channel with constructor delegation and custom account-ID equality (`csxx run examples/InvoiceJournal --release`).
- **[RecordStress](examples/RecordStress/README.md)** — Four producer tasks push generic record batches as JSON over a bounded channel to a single verifying consumer (`csxx run examples/RecordStress --release -- 4`).
- **[RewardPoints](examples/RewardPoints/README.md)** — Infers generic sequence elements from a list-returning lambda and fuses array filtering, projection, and checked `Sum` into a single zero-allocation pass (`csxx run examples/RewardPoints --release`).
- **[Taskbook](examples/Taskbook/README.md)** — Interactive and command-line task manager persisting state to `tasks.taskbook`, complete with search, archiving, webhook sync, and unit tests (`csxx test examples/Taskbook`).

### Spans, pooled memory, and C interoperability

```sh
csxx run examples/LeasedCopy --release
csxx run examples/PacketEditor --release
csxx test examples/PacketEditor
csxx run examples/FrameInspector --release
csxx emit-header examples/AbiProbe
csxx abi examples/AbiProbe --struct Packet
csxx run examples/AbiProbe --release
```

- **[LeasedCopy](examples/LeasedCopy/README.md)** — Copies and verifies 131,073 bytes through one `MemoryPool<byte>.Shared` rental held safely across `await` ([byte memory](docs/byte-memory.md), [stream lifetime rules](docs/stream-memory.md)).
- **[PacketEditor](examples/PacketEditor/README.md)** — Builds and strips a framed binary packet in-place inside a `stackalloc` buffer using overlap-safe `Span<byte>.CopyTo`.
- **[FrameInspector](examples/FrameInspector/README.md)** & **[ByteViews](examples/ByteViews/Program.csxx)** — Validate PNG headers, CRC32 checksums, and 64-bit RGBA16 buffer requirements using [`uint`, `ulong`, and `checked` arithmetic](docs/numerics.md).
- **[AbiProbe](examples/AbiProbe/README.md)** & **[Native](examples/Native)** — Generate a C11 header with `csxx emit-header`, verify struct size, alignment, and field offsets between Clang and LLVM with `csxx abi`, and link native C functions directly into the binary ([native ABI guide](docs/native-abi.md)).

### Native HTTP/HTTPS services and SQLite / PostgreSQL storage

- **[OrdersApi](examples/OrdersApi/README.md)** — Production-style native HTTPS service with asynchronous [PostgreSQL](docs/postgres.md) connection pooling, [TLS rotation](docs/http-server.md#https), [scoped JWT permissions](docs/middleware.md#signed-tokens-and-permissions), fixed-window rate limits, JSON metrics, and graceful drain ([operator guide](docs/service-operations.md)). With local PostgreSQL tools and OpenSSL 3 installed, run the isolated end-to-end cluster verifiers:
  ```sh
  python3 -B tools/verify_orders_api.py --compiler target/release/csxx
  python3 -B tools/verify_orders_service.py --compiler target/release/csxx
  ```
- **[StoreApi](examples/StoreApi/README.md)** & **[NotesClient](examples/NotesClient/README.md)** — Concurrent HTTP/1.1 Keep-Alive CRUD service backed by [SQLite WAL](docs/sqlite.md) with task-owned reader/writer connections, grouped commits, and optimistic revision checks:
  ```sh
  csxx run examples/StoreApi --release -- notes.db 8090
  ```
  In a second terminal, race eight concurrent edits against revision 1 (one commits, seven receive HTTP 409) and inspect health:
  ```sh
  csxx run examples/NotesClient --release -- 8090
  curl -sS http://127.0.0.1:8090/health
  ```
- **[InventoryApi](examples/InventoryApi/README.md)** & **[InventoryClient](examples/InventoryClient/README.md)** — Idempotent SQLite stock reservation service tested against contention and crash recovery ([backend stability](docs/backend-stability.md)):
  ```sh
  csxx run examples/InventoryApi --release -- stock.db 8091
  ```
  ```sh
  csxx run examples/InventoryClient --release -- 8091 7 3
  csxx run examples/InventoryClient --release -- 8091
  ```
- **[CapacityApi](examples/CapacityApi/README.md)** — Bounded loopback REST listener demonstrating [buffer budgets](docs/http-server.md#buffer-budgets), [per-request timing](docs/listener-profile.md), and immediate HTTP 503 overload shedding:
  ```sh
  csxx run examples/CapacityApi --release -- 8090 4 1
  ```
  ```sh
  curl -H 'Content-Type: application/json' -d '[40,2]' http://127.0.0.1:8090/sum
  curl -d '' http://127.0.0.1:8090/stop
  ```
- **[ConcurrentApi](examples/ConcurrentApi/README.md)** & **[Api](examples/Api)** — In-memory asynchronous JSON report aggregation paired with a bounded event channel (`ConcurrentApi`) and a minimal sequential HTTP listener (`Api`). Loopback HTTP examples use disposable local data without TLS or authentication unless noted.

### Concurrency, async I/O, and core language samples

```sh
csxx run examples/Hello
csxx run examples/Json
csxx run examples/Async --release
csxx run examples/Continuations --release
csxx run examples/Channels --release
csxx run examples/BoundedQueue --release
csxx run examples/WorkQueue --release
csxx run examples/AsyncCopy --release
csxx run examples/FileHash --release
csxx run examples/BatchReport --release
csxx run examples/ResilientBatch --release
csxx run examples/PairedRequests --release
csxx run examples/Analytics --release
csxx run examples/Payments --release
csxx test examples/Payments
csxx run examples/Collections -- tea "iced coffee" tea milk
csxx test examples/Collections
csxx run examples/Objects --release
csxx test examples/Objects/Store
csxx test examples/Measure/Geometry
csxx run examples/Catalog
csxx run examples/Memory
csxx run examples/Primes --release
```

Key highlights among these standalone programs:
- **Async & scheduling**: [Async](examples/Async/Program.csxx) and [Continuations](examples/Continuations/Program.csxx) (`CSXX_WORKERS=1` runs stackless continuations on a single worker), [Channels](examples/Channels/README.md) (8-slot async backpressure), [BoundedQueue](examples/BoundedQueue/README.md) and [WorkQueue](examples/WorkQueue/README.md) (multi-worker producer/consumer pipelines), [BatchReport](examples/BatchReport/README.md) and [ResilientBatch](examples/ResilientBatch/README.md) (`Task.WhenAll`/`WhenAny` timeouts and ordered diagnostics), [PairedRequests](examples/PairedRequests/README.md) and [Probe](examples/Probe/README.md) ([async HTTP](docs/http-async.md) with cancellation).
- **Files & streams**: [AsyncCopy](examples/AsyncCopy/README.md) ([`await using`](docs/async-disposal.md) and non-overwriting async stream transfers), [FileHash](examples/FileHash/README.md) (64 KiB buffered Adler-32 checksums), [Measure](examples/Measure) ([UTF-8 file output](docs/file-async.md) and library tests).
- **Core types & memory**: [Json](examples/Json/Program.csxx) and [Analytics](examples/Analytics/Program.csxx) ([two-pass native UTF-8 JSON](docs/json.md) and LINQ queries), [Payments](examples/Payments) (custom exceptions and `finally` cleanup), [Collections](examples/Collections) (`List<T>` and `Dictionary<TKey, TValue>`), [Objects](examples/Objects) (inheritance and interface dispatch), [Catalog](examples/Catalog) (generic multi-project library), [Memory](examples/Memory) (`Swap<int>` and scoped `unsafe` pointers), and [Primes](examples/Primes) (prime sieve benchmark up to 1,000,000 printing `78498`).

---

## Projects, packages, and CLI reference

Create applications and multi-project libraries with `.csxxproj` manifests, or package source libraries into SHA-256-pinned `.csxxpkg` archives for offline reproducible builds:

```sh
csxx new console -o App
csxx new classlib -o MathKit
csxx add App reference MathKit/MathKit.csxxproj
csxx test MathKit
csxx check App
csxx publish App -c Release
```

```sh
csxx pack examples/Catalog/Collections --version 1.0.0 --output packages
csxx new console -o Inventory
csxx add Inventory package packages/Demo.Collections.1.0.0.csxxpkg
csxx restore Inventory
csxx symbols Inventory
```

See [project conventions and native tests](docs/language.md#projects-and-tests) and the [source package guide](docs/packages.md) for HTTPS package pins and digest verification.

### CLI commands

| Command | Result |
| --- | --- |
| `csxx new [console\|classlib\|list] [-o dir] [-n name] [--use-program-main]` | Create a console app (`Console.WriteLine("Hello, World!");` or `Program.Main`) or source library |
| `csxx add [project] package <id\|url\|file> [--version range] [-s url] [--sha256 hash]` | Add a SemVer registry package, `.csxxpkg` archive, or SHA-256-pinned HTTPS package |
| `csxx add [project] reference <path.csxxproj>` | Reference a local source library project |
| `csxx pack [path] --version x.y.z [-o dir]` | Package a source library (including transitive `PackageReference` metadata) |
| `csxx restore [path] [--locked] [-s url]` | Resolve SemVer dependencies, write or verify `csxx.lock`, and verify SHA-256 pins |
| `csxx build [path] [-c Debug\|Release] [--target triple] [--bare-metal] [--emit-csxxlib] [--lto thin\|full] [--sanitize list] [--prove]` | Compile and link a native binary, `.wasm`, bare-metal/UEFI image, `.csxxlib` bitcode bundle, or `.o` object |
| `csxx run [path] [--project path] [-c Debug\|Release] [--sanitize list] [-- args...]` | Build (reusing the incremental cache), execute, and forward the exit status |
| `csxx test [path] [-c Debug\|Release] [--sanitize list]` | Build and run native test methods declared in the project |
| `csxx fuzz [path] [--target Class.Method] [--runs N] [--corpus dir] [--repro file] [--sanitize list]` | Run built-in SanitizerCoverage evolutionary fuzzing against `[FuzzTarget]` methods |
| `csxx publish [path] [-c Release\|Debug] [-r rid] [-o dir] [--lto thin\|full] [--pgo-use file] [--strip] [--prove]` | Compile and stage a self-contained native AOT release binary into `publish/` |
| `csxx watch [run\|test\|check\|build] [path] [-- args...]` | Watch `.csxx`, `.csxxproj`, and `.c` sources and automatically rebuild or restart |
| `csxx check [path] [--no-gc \| --bare-metal]` | Parse and type-check sources without invoking Clang |
| `csxx prove [path] [--lean] [--llvm] [--whole] [--deny-overflow] [--bare-metal]` | Verify scalar, `struct`, `[Invariant]`, and `Span<T>` contracts with Z3 and optional Lean 4 proof replay |
| `csxx symbols [path]` | Emit declarations and source locations as JSON for tooling |
| `csxx emit-ir [path] [-r rid] [--no-gc \| --bare-metal]` | Print textual LLVM IR for the host or a cross-compilation target |
| `csxx emit-header [path]` | Generate C11 prototypes for `[DllImport("__Internal")]` declarations |
| `csxx abi [path] --struct <Name>` | Compare a struct's size, alignment, and field offsets between C and LLVM |
| `csxx fmt [path] [--check]` | Format project `.csxx` sources with `clang-format` or check formatting |
| `csxx clean [path] [-c Debug\|Release] [-r rid] [--cache] [--all]` | Remove project `bin` / `obj` outputs and/or clear the shared build cache |
| `csxx doctor [--json]` | Verify host compiler versions, headers, and native linking |

A `path` argument accepts a single `.csxx` file, a `.csxxproj` file, or a directory containing one project (defaulting to the current directory). Debug builds emit `bin/Debug/<App>` and `obj/Debug/<App>.ll` (`-O0` with full local-variable DWARF symbols on Unix and CodeView `.pdb` symbols on Windows); `--release` emits `bin/Release/<App>` with Clang `-O2` and dead-code stripping. Set `CSXX_STACK_TRACE=1` to print unhandled managed stack traces on stderr, `CSXX_BUILD_TRACE=1` to inspect [incremental cache](docs/incremental-builds.md) hits, or pass `--no-cache` for a clean compile.

---

## Build from source

Install current stable Rust with Cargo alongside Clang 15+ and your platform linker (plus `libcurl` and `libsqlite3` development headers on Linux):

```sh
git clone https://github.com/CSharpX/csharpx-lang.git
cd csharpx-lang
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
csxx doctor
csxx run examples/Hello
```

In PowerShell, update `PATH` with `$env:PATH = "$PWD\target\release;$env:PATH"`. For a persistent local binary in `~/.cargo/bin`, run `cargo install --path . --locked`.

- **Documentation handbook**: Browse [`docs/README.md`](docs/README.md) for all 54 engineering guides organized by topic.
- **Editor & Language Server**: See [`editors/vscode/README.md`](editors/vscode/README.md) to package the VSIX extension or launch the zero-dependency Node.js stdio LSP server in other editors.
- **Benchmarks & diagnostics**: See [native performance](docs/performance.md), [request log comparisons](docs/log-performance.md), [GC heap profiling](docs/gc-profile.md), and [soak testing](docs/soak.md).
- **Contributing**: See [`docs/CONTRIBUTING.md`](docs/CONTRIBUTING.md) for test suites, [LLDB/GDB source debugging](docs/CONTRIBUTING.md#debug-a-csharpx-program), formal verification checks, and SDK packaging.

## License

- The [Rattle proof components](formal/third_party/rattle/README.md) retain their Apache-2.0 license and upstream notices.
- The [eight-digit decimal parser](runtime/third_party/rust/README.md) adapts Rust's standard library under its [MIT license](runtime/third_party/rust/LICENSE-MIT).
- The [XXH32 implementation](runtime/third_party/xxhash/README.md) adapts xxHash under its [BSD 2-Clause license](runtime/third_party/xxhash/LICENSE).

[MIT](LICENSE) © 2026 CSharpX contributors. Dependencies retain their respective licenses.
