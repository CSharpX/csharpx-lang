# CSharpX

**CSharpX — The familiarity of C#, the control of a systems language.**

[![CI](https://github.com/CSharpX/csharpx-lang/actions/workflows/ci.yml/badge.svg)](https://github.com/CSharpX/csharpx-lang/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Website](https://csharpx.github.io/csharpx-lang/) · [Downloads](https://csharpx.github.io/csharpx-lang/download/) · [Language guide](docs/language.md) · [C# compatibility](docs/compatibility.md) · [Packages](docs/packages.md) · [Compiler design](docs/design.md) · [Benchmarks](benchmarks/workload) · [Roadmap](docs/roadmap.md) · [VS Code and LSP](editors/vscode) · [Contributing](docs/CONTRIBUTING.md)

CSharpX is an experimental systems language with C# syntax. The Rust compiler, `csxx`, type-checks `.csxx` files and emits LLVM IR directly. Clang compiles and links a native executable with a small C runtime. The entire pipeline runs without .NET, CIL or a JIT.

## Start in two commands

Install the [0.29.1 preview](https://github.com/CSharpX/csharpx-lang/releases/tag/v0.29.1-alpha.1) once, then run these commands in a writable folder.

```sh
csxx new HelloWorld
csxx run HelloWorld
```

```text
Hello, CSharpX!
```

### macOS · Homebrew

```sh
brew install csharpx/tap/csharpx
```

The [CSharpX tap](https://github.com/CSharpX/homebrew-tap) supports Apple Silicon and Intel. Homebrew uses the Xcode Command Line Tools. Use the full name above for installation and reinstallation. If you prefer `brew install csharpx`, [set up the tap and check formula trust](https://github.com/CSharpX/homebrew-tap#readme) first.

### Windows x64 · PowerShell

Download the [installer](https://github.com/CSharpX/csharpx-lang/releases/download/v0.29.1-alpha.1/install.ps1) in an empty directory. The `-WithLLVM` option installs a private LLVM-MinGW toolchain alongside the SDK.

```powershell
Invoke-WebRequest -UseBasicParsing https://github.com/CSharpX/csharpx-lang/releases/download/v0.29.1-alpha.1/install.ps1 -OutFile install.ps1
.\install.ps1 -WithLLVM
```

Developers with LLVM, the Visual Studio C++ Build Tools and Windows SDK can omit `-WithLLVM` in Developer PowerShell. The [WinGet manifests](packaging/) are for local validation. `CSharpX.SDK` has no public WinGet listing yet.

### Ubuntu 24.04 x64 · Shell

Run in an empty directory. The optional `--with-tools` flag asks `sudo apt-get` to install Clang, build tools, unzip, libcurl and SQLite development headers.

```sh
curl -fsSLO https://github.com/CSharpX/csharpx-lang/releases/download/v0.29.1-alpha.1/install.sh
sh install.sh --with-tools
export PATH="$HOME/.csharpx/bin:$PATH"
```

The [shell installer](https://github.com/CSharpX/csharpx-lang/releases/download/v0.29.1-alpha.1/install.sh) also works on macOS with `sh install.sh`. Both installers verify the ZIP checksum and test native linking. Rust and Cargo are only needed to build the compiler itself.

### Downloads and setup

[Website](https://csharpx.github.io/csharpx-lang/) · [Prebuilt SDKs](https://github.com/CSharpX/csharpx-lang/releases/tag/v0.29.1-alpha.1) · [VS Code extension](https://github.com/CSharpX/csharpx-lang/releases/download/v0.29.1-alpha.1/csharpx-0.29.1.vsix) · [Checksums](https://github.com/CSharpX/csharpx-lang/releases/download/v0.29.1-alpha.1/SHA256SUMS) · [Offline install, PATH and removal](docs/install.md)

Run `csxx doctor` to check native linking. Projects need Clang 15+ with host headers and a linker. Formatting uses `clang-format`. To override either tool, set `CSXX_CLANG` or `CSXX_CLANG_FORMAT`. Run the examples below from a checkout or an extracted SDK. With Homebrew, copy the `examples` directory from `$(brew --prefix csharpx)/libexec` into a writable folder first.

## Try 0.34 development

[Build from source](#build-from-source) on `main` to try these changes.
The public installers above stay on the verified 0.29.1 preview.

```sh
target/release/csxx run examples/ByteSearch --release
target/release/csxx run examples/Utf8Fields --release
target/release/csxx run examples/BatchTotals --release
target/release/csxx run examples/ParcelDesk --release
target/release/csxx build examples/ParcelDesk --release --print-path
```

The [eight-worker benchmark](benchmarks/workload-vector/throughput.md)
compares reusable buffers and short-key lookup with optimized Rust.
See [checked little-endian reads](docs/byte-views.md#reading-a-little-endian-word)
and the [previous scheduling experiments](benchmarks/workload-vector/multicore.md).
[Worker array reuse and pause feedback](docs/gc-pause.md) and
[StoreApi queue draining](docs/latency.md#testing-queue-draining-in-034)
are independent experiments. Both are disabled by default.
The [formal checks](formal/README.md) cover specific invariants of these
policies. Timing targets require measurements on the deployment host.

[ByteSearch](examples/ByteSearch/README.md) scans a UTF-8 log record
with `IndexOfAnyInRange` and hashes the borrowed route with `XxHash32`.
The [request log benchmark](benchmarks/workload-vector/README.md) compares
one reader and eight file partitions with optimized Rust. See the
[compiler guide](docs/codegen32.md) for inlining and loop guards, and
the [Lean models](formal/README.md) for byte searches and dictionary lookup.

[Utf8Fields](examples/Utf8Fields/README.md) totals signed stock movements.
It [parses UTF-8 bytes](docs/utf8-parsing.md) directly into a
stack-allocated `Span<int>`. The sample prints a net change of 140.
[Scalar spans](docs/byte-views.md) support eight element types. The
compiler can [remove redundant checks](docs/bounds-checks.md) in
counted loops.

[BatchTotals](examples/BatchTotals/README.md) reads JSON Lines, transfers
strings through a bounded blocking collection and matches positional
records. It prints `1,595.50 kg, 1 rejected` using invariant `N2` formatting.
The two programs listed as differences in the 0.29.1 comparison suite
are now [positive test cases](tests/compatibility/README.md). These
programs cover a small subset of the corresponding .NET APIs.

[ParcelDesk](examples/ParcelDesk/README.md) uses nested property patterns
to route parcels and send missing addresses to review. Follow the
[first-run guide](docs/first-run.md) to launch the binary outside its
project, or use `--json` for a machine-readable build result. The
[roadmap](docs/roadmap.md) lists the remaining beta criteria.

### Check a contract

With Z3 on `PATH`, prove both methods in [VerifiedArithmetic](examples/VerifiedArithmetic/README.md).
The counter loop uses an invariant and a decreasing measure. A failed
contract blocks a build that requests `--prove`.

```sh
target/release/csxx prove examples/VerifiedArithmetic
target/release/csxx build examples/VerifiedArithmetic --release --prove
```

The [proof guide](docs/proofs.md) covers counterexamples, Lean replay and
LLVM checks across direct calls. For [VerifiedDispatch](examples/VerifiedDispatch/README.md),
check all six methods and the exact bytes of a Linux x86-64 executable
with Z3, Lean 4.24.0 and Clang.

```sh
target/release/csxx build examples/VerifiedDispatch --release --prove --elf --deny-overflow --timeout-ms 60000 --emit dispatch-proof
```

The [closed program](docs/closed-programs.md) returns 42. Its image proof
is restricted to an exit-only instruction sequence. The separate
[runtime models](formal/README.md) cover task publication, cancellation,
heap transfer and the StoreApi commit protocol. The complete compiler,
runtime and operating system remain outside these proofs.

## Reproduce the preview from source

The 0.29.1 preview includes [monotonic timing](docs/tasks.md#measure-elapsed-time)
and [adaptive SQLite grouping](docs/latency.md#adaptive-grouping-in-029).
The Windows comparison measures write P99 and P99.9 against the 0.28
application on the same host. A [fixed-rate insert test](benchmarks/store-arrivals/README.md)
includes client queueing, counts dropped requests and checks every
acknowledged row against SQLite after shutdown. Use
[`--database-dir` and write budgets](docs/latency.md#validate-the-data-volume)
to test the intended deployment volume.
See the [deployment check](docs/service-operations.md#verify-a-read-only-deployment)
for the six-request HTTPS stock example.

To reproduce the published SDK, check out `v0.29.1-alpha.1` in a clean
clone. Follow [build from source](#build-from-source) and run the
commands below from the repository root.

```sh
cargo build --release --locked
target/release/csxx build examples/RewardPoints --release
CSXX_BUILD_TRACE=1 target/release/csxx run examples/RewardPoints --release -- 199 -100 2000
target/release/csxx run examples/LeasedCopy --release
target/release/csxx run examples/PacketEditor --release
target/release/csxx test examples/PacketEditor
target/release/csxx emit-header examples/AbiProbe
target/release/csxx abi examples/AbiProbe --struct Packet
target/release/csxx run examples/AbiProbe --release
```

Try [OrdersApi](examples/OrdersApi/README.md) with native [PostgreSQL](docs/postgres.md),
[HTTPS](docs/http-server.md#https) and [JWT permissions](docs/middleware.md#signed-tokens-and-permissions).
The [operator guide](docs/service-operations.md) covers asynchronous transactions,
rate limits, TLS rotation, metrics and graceful shutdown.
With PostgreSQL server tools and OpenSSL 3 installed, run an isolated test
using a temporary cluster, generated credentials and concurrent clients.

```sh
python3 -B tools/verify_orders_api.py --compiler target/release/csxx
python3 -B tools/verify_orders_service.py --compiler target/release/csxx
```

See the [endurance test](docs/backend-stability.md#ordersapi-endurance)
and [StoreApi latency measurements](docs/latency.md).

Try the native [stock reservation service](examples/InventoryApi/README.md).
Start it with a fresh database and run the client in a second terminal.

```sh
target/release/csxx run examples/InventoryApi --release -- stock.db 8091
```

```sh
target/release/csxx run examples/InventoryClient --release -- 8091 7 3
target/release/csxx run examples/InventoryClient --release -- 8091 7 3
target/release/csxx run examples/InventoryClient --release -- 8091
```

Both writes use key 7. The last command prints `{"available":61}`.
Stop the loopback service with Ctrl+C. See [backend stability](docs/backend-stability.md)
for contention, crash recovery and [sustained HTTP and SQLite tests](benchmarks/backend-soak/README.md).
[StoreApi](examples/StoreApi/README.md) now reuses task-owned SQLite
reader and writer connections and groups queued writes. See [paired measurements](docs/performance.md#sqlite-writer-reuse-in-026)
for median and tail latency. [GC diagnostics](docs/gc-profile.md) include an
optional shared budget for cached small objects across heaps.
The SDK and examples remain alpha software.

The `run` command for RewardPoints reuses its first build. Trace events on
stderr show which phases ran and which results came from the cache. Use
`--no-cache` to force a fresh compile. See [incremental builds and linking](docs/incremental-builds.md),
[clean-build comparisons](benchmarks/incremental-build/README.md) and
[editor responsiveness](editors/vscode/README.md).

[RewardPoints](examples/RewardPoints/README.md) prints `Reward points = 42`.
It infers a generic element type from a list-returning lambda and totals
eligible payments in one pass. Integer `Sum` now throws `OverflowException`
on the first overflowing addition. See [query semantics](docs/functions.md#filtering-projection-and-integer-totals)
and the [array query measurements](benchmarks/linq-pipeline/README.md).

For a local REST service with four handlers and Keep-Alive, start
[CapacityApi](examples/CapacityApi/README.md). In another terminal try
the JSON endpoint and request a clean shutdown.

```sh
target/release/csxx run examples/CapacityApi --release -- 8090 4 1
```

```sh
curl -H 'Content-Type: application/json' -d '[40,2]' http://127.0.0.1:8090/sum
curl -d '' http://127.0.0.1:8090/stop
```

The first response is `{"count":2,"sum":42}`. The example returns HTTP 503
for excess work. See [listener budgets](docs/http-server.md#buffer-budgets),
[request timing](docs/listener-profile.md) and
[scheduled arrivals](docs/listener-capacity.md) and the
[0.22 and 0.23 loopback measurements](benchmarks/results/listener-0.23/README.md).

[LeasedCopy](examples/LeasedCopy/README.md) copies and verifies 131,073 bytes
with one pooled buffer. Pass `-- input.bin output.bin` after `--release` to
try a file. Choose a new destination. [Byte memory](docs/byte-memory.md)
can live across awaits. [Asynchronous stream transfers](docs/stream-memory.md)
hold their buffers through completion, including cancellation. The
[copy benchmark](benchmarks/io_copy.py) checks each output against its input.

[PacketEditor](examples/PacketEditor/README.md) writes and validates a sensor
frame in one `stackalloc` buffer. It uses [`Span<byte>` and `ReadOnlySpan<byte>`](docs/byte-views.md)
to move overlapping bytes in both directions. The compiler diagnoses escaping
stack views and keeps the synchronous work before `await` in a separate frame.

[AbiProbe](examples/AbiProbe/README.md) shows how to include a generated
[C header](docs/native-abi.md), exercise scalar calls and compare a numeric
record's size, alignment and field offsets between C and LLVM.

[FrameInspector](examples/FrameInspector/README.md) reads a PNG header,
verifies its CRC32 and checks a 64-bit buffer size. It uses
[`uint`, `ulong` and checked arithmetic](docs/numerics.md) with an
[array-backed `ReadOnlySpan<byte>`](docs/byte-views.md). The
[ByteViews example](examples/ByteViews/Program.csxx) shows how a slice
reflects later writes to the original array. The [PNG benchmark](benchmarks/README.md)
compares two compiler builds on the same validated headers.

## Work with records

[StockLedger](examples/StockLedger/README.md) uses [positional record classes](docs/language.md#positional-record-classes)
for dictionary keys and a [readonly record struct](docs/language.md#positional-record-structs)
for totals. It updates inventory balances with `with` copies. Run the examples from the SDK directory with
`csxx` on PATH or use the compiler built from source.

```sh
csxx run examples/StockLedger --release -- --json 5
```

```json
{"Sku":"M8","Accepted":true,"OnHand":17,"Reserved":7,"Available":10}
```

[InvoiceJournal](examples/InvoiceJournal/README.md) groups nested invoice
records by account ID across a rename. It uses a delegating constructor,
a readonly field, custom equality and a JSON channel.

```sh
csxx run examples/InvoiceJournal --release
```

[RecordStress](examples/RecordStress/README.md) sends batches of generic
records through a bounded channel as JSON. Four producers share the channel.
A single reader checks the sequence for each store and recomputes every total.

```sh
csxx run examples/RecordStress --release -- 4
```

```text
Verified 1024 orders, 32 keys, 1536 net units, 302592 cents.
```

## What's in the preview

The **0.29.1 preview** adds generic positional records, typed equality,
[nested JSON](docs/json.md#positional-records) and queue storage reuse.
It keeps [asynchronous PostgreSQL](docs/postgres.md),
cancellable pool waits and [HTTPS service controls](docs/service-operations.md).
[OrdersApi](examples/OrdersApi/README.md) demonstrates scoped JWT permissions,
rate limiting, TLS rotation, metrics and graceful shutdown. Use test data.
[Windows latency measurements](docs/latency.md) still show variability.

[Release CI](https://github.com/CSharpX/csharpx-lang/actions/runs/50317819442)
verified the four native SDK builds. The [308 Roslyn cases](https://csharpx.github.io/csharpx-lang/compatibility/)
cover 170 matching programs, 136 shared rejections and 2 known differences.

The [memory guide](docs/memory.md) explains the default tracing collector, scoped scalar pointers and native interoperability. Hybrid and Freestanding are design targets.

Use `csxx doctor --json` for a machine-readable environment report. [Managed heap profiles](docs/gc-profile.md) show task allocations, transfers and collection pauses. The [log benchmark](docs/log-performance.md) compares the original application with and without compiler optimization and two buffered implementations.

The 0.19 alpha introduced [persistent HTTP connections](docs/http-server.md#persistent-connections), a [routing library](docs/routing.md), [native SQLite](docs/sqlite.md) and more [generic inference](docs/generic-inference.md). [StoreApi](examples/StoreApi/README.md) serves concurrent requests with revision checks and durable storage. [NotesClient](examples/NotesClient/README.md) demonstrates conflicting edits and verifies the winning revision.

The 0.18 alpha introduced [asynchronous HTTP serving](docs/http-server.md#asynchronous-requests), [channels](docs/channels.md) and [generic inference](docs/generic-inference.md) for more collection expressions, lambdas and method groups. [ConcurrentApi](examples/ConcurrentApi/README.md) uses asynchronous accepts and a bounded event channel to serve JSON requests while other clients wait for events.

The 0.17 alpha introduced [asynchronous stream transfers](docs/streams.md#asynchronous-transfers), [`await using`](docs/async-disposal.md), `File.Open` with `FileMode` and [bounded producer and consumer queues](docs/bounded-queue.md). Try [AsyncCopy](examples/AsyncCopy/README.md) to copy a file without overwriting an existing destination.

The native library includes [unsigned bytes](docs/byte.md), [binary streams and deterministic disposal](docs/streams.md), a [thread-safe FIFO queue](docs/concurrent-queue.md) and a [native HTTP listener](docs/http-server.md) with 16 active slots by default and a configurable limit of 1,024. Try [FileHash](examples/FileHash/README.md) to checksum large files with a reusable 64 KiB buffer.

Use [`Task.WhenAll` and `Task.WhenAny`](docs/task-composition.md), [asynchronous text and line I/O](docs/file-async.md) and the [native scheduler](docs/performance.md) to process files concurrently. A [native soak test](docs/soak.md) exercises task groups, file operations, GC, cancellation and recovery under load.

The preview also supports [constrained generic inference and dispatch](docs/generic-inference.md), [cross-thread closures and atomic updates](docs/tasks.md#worker-closures), [asynchronous HTTP with cancellation](docs/http-async.md) and [LINQ joins, hash grouping and multi-key sorting](docs/functions.md). Try [Probe](examples/Probe/README.md) to run concurrent GETs and summarize their status codes. A pending [`await`](docs/tasks.md#what-can-suspend) releases its worker through native LLVM continuations. The supported C# 14 subset, runtime ABI and SDK are experimental.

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

Save this as `Distance.csxx` and run `csxx run Distance.csxx`. It prints `Distance: 5`.

## Try a persistent REST API

In the first terminal, start the server in a writable directory with a fresh database.

```sh
csxx run examples/StoreApi --release -- notes.db 8090
```

In a second terminal, create a note and submit eight edits against revision one.

```sh
csxx run examples/NotesClient --release -- 8090
```

One edit commits and the other seven receive HTTP 409. Restart the server with the same file and read the note again. Use the printed ID if the database already contained notes.

```sh
csxx run examples/NotesClient --release -- 8090 1
curl -sS http://127.0.0.1:8090/health
```

[StoreApi](examples/StoreApi/README.md) uses GET, POST, PUT and DELETE, a bounded set of asynchronous request handlers, HTTP/1.1 Keep-Alive and SQLite WAL. The service is a local preview. SQLite calls occupy workers, writes serialize and the server has no TLS, authentication or public binding. Use non-sensitive test data.

## Run the concurrent JSON service

Start the server from a checkout or SDK directory.

```sh
csxx run examples/ConcurrentApi --release -- 8090
```

Create and retrieve a report from another terminal, then read the queued event.

```sh
curl -sS -H 'Content-Type: application/json' -d '[7,-2,12]' http://127.0.0.1:8090/reports
curl -sS http://127.0.0.1:8090/reports/1
curl -sS -X POST http://127.0.0.1:8090/events/next -d ''
```

The first request creates a summary with ID 1 and sum 17. An empty event queue waits for up to two seconds while other requests can proceed. The [example](examples/ConcurrentApi/README.md) uses eight slots by default, keeps 128 reports in memory and listens on IPv4 loopback only. Stop it with Ctrl+C. It has no authentication, TLS or persistent storage.

## Try a sequential JSON service

Run `csxx run examples/Api --release -- 8090 2`. In a second terminal, send two requests.

```sh
csxx run examples/Http -- http://127.0.0.1:8090/health
csxx run examples/Http -- http://127.0.0.1:8090/sum "[40,2]"
```

The second response contains `{"count":2,"sum":42}`. The server stops after the second request. It accepts one connection at a time on IPv4 loopback. See the [protocol limits](docs/http-server.md#protocol-boundaries).

## Run a real CLI

From the repository or extracted SDK root, run `csxx run examples/Taskbook`. The app creates `tasks.taskbook` in the working directory on the first successful edit. Try these commands at the prompt.

```text
add Write release notes
add Review the build
done 1
stats
quit
```

Run `csxx run examples/Taskbook -- list` to read the tasks in a new process. Build once with `csxx build examples/Taskbook --release` to run `examples/Taskbook/bin/Release/taskbook` directly. See the [command guide](examples/Taskbook/README.md) for search, archive, restore and webhook delivery.

## Try the examples

Run these commands in the extracted SDK or the repository root with `csxx` on `PATH`.

```sh
csxx run examples/Hello
csxx run examples/Json
csxx run examples/Async --release
csxx run examples/ResilientBatch --release
csxx run examples/BatchReport --release
csxx run examples/FileHash --release
csxx run examples/AsyncCopy --release
csxx run examples/Channels --release
csxx run examples/BoundedQueue --release
csxx run examples/WorkQueue --release
csxx run examples/PairedRequests --release
csxx run examples/Continuations --release
csxx run examples/Analytics --release
csxx test examples/Taskbook
csxx build examples/Http --release
csxx run examples/Payments --release
csxx test examples/Payments
csxx run examples/Collections -- tea "iced coffee" tea milk
csxx test examples/Collections
csxx run examples/Objects --release
csxx test examples/Objects/Store
csxx run examples/Measure -- report.txt
csxx test examples/Measure/Geometry
csxx run examples/Catalog
csxx run examples/Memory
csxx run examples/Native
csxx run examples/Primes --release
```

- [Json](examples/Json/Program.csxx) reads a task list, checks each completion flag and serializes a report. Pass `-- tasks.json` to supply your own data or `-- --report` to read a one-line JSON report from standard input.
- [Async](examples/Async/Program.csxx) starts two tasks to parse stock changes and returns a combined total of 18. Use `-- first.json second.json` to process two files.
- [AsyncCopy](examples/AsyncCopy/README.md) verifies an in-memory binary sample or copies a source file to a new path. Pass `-- source.bin destination.bin` to use files.
- [Channels](examples/Channels/README.md) transfers 1,000 values with asynchronous backpressure through an eight-slot channel.
- [BoundedQueue](examples/BoundedQueue/README.md) coordinates producers and consumers with a capacity limit and checks their sum.
- [FileHash](examples/FileHash/README.md) computes Adler-32 checksums. Pass one or more file paths after `--`.
- [WorkQueue](examples/WorkQueue/README.md) distributes order lines to four workers and totals accepted orders.
- [PairedRequests](examples/PairedRequests/README.md) opens two HTTP requests on loopback and replies to the second first.
- [BatchReport](examples/BatchReport/README.md) races concurrent file reads against a shared timer, skips invalid measurements and prints a JSON summary.
- [ResilientBatch](examples/ResilientBatch/README.md) skips malformed and out-of-range readings, keeps diagnostics in input order and reports a total of 42.
- [Analytics](examples/Analytics/Program.csxx) processes a JSON array of request timings. Its two queries print totals of 155 ms and 100 ms with the default data. Try `-- '[1,40,39,50]'` for custom input.
- [Probe](examples/Probe/README.md) groups a recorded batch offline or checks up to 32 HTTP endpoints concurrently. Run `csxx run examples/Probe --release` to try the offline example.
- [Continuations](examples/Continuations/Program.csxx) awaits two calculations and prints `done 42`. Set `CSXX_WORKERS=1` to try it on one worker.
- [Http](examples/Http/Program.csxx) sends a GET when passed a URL. Supply a second argument containing JSON for a POST. The program prints the status and response text.
- [Payments](examples/Payments) starts a wallet with 50 credits and tries three payments. The middle payment throws a `PaymentException`. The program catches it, reports the balance in `finally` and processes the last payment. It collects 17 credits and ends with 31 after two fees. Try changing the amounts in [Program.csxx](examples/Payments/Program.csxx).
- [Collections](examples/Collections) counts orders with `List<string>` and `Dictionary<string, int>`. The command above prints `tea = 2`, `iced coffee = 1`, `milk = 1` and `Total = 4`. In VS Code, try Signature Help on either `Report.Print` call.
- [Objects](examples/Objects) updates one counter through two references. The count goes from `3` to `5` to `8`. An `IDescription[]` holds a heading and the counter. Use Go to Definition on `line.Describe()` for the interface and on `box.Value.Describe()` for the implementation.
- [Measure](examples/Measure) reads two coordinates. Enter `3` and `4` on separate lines to see `Distance from origin: 5`. It writes the result to a new UTF-8 file if a path is supplied. The [Geometry library](examples/Measure/Geometry) includes two tests.
- [Catalog](examples/Catalog) imports `Demo.Collections`, stores inventory in an array of `Entry<string, int>` and prints a total of `8`. Try Go to Definition on `item.Value` to jump into the library.
- [Memory](examples/Memory) swaps two array elements with `Swap<int>` and updates a local through a pointer. It prints `42`.
- [Native](examples/Native) calls a C function linked into the executable. It prints `6`.
- [Primes](examples/Primes) counts primes up to one million. It prints `78498`.

## Share a library

```sh
csxx pack examples/Catalog/Collections --version 1.0.0 --output packages
csxx new Inventory
csxx add packages/Demo.Collections.1.0.0.csxxpkg --project Inventory
csxx symbols Inventory
```

The CLI records the exact version, source and SHA-256 in the project file. Build offline from the verified cache. Run `csxx restore Inventory` to fetch missing packages. The [package guide](docs/packages.md) also covers HTTPS downloads with an explicit digest.

## Create a project

```sh
csxx new App
csxx new --lib MathKit
csxx add MathKit/MathKit.csxxproj --project App
csxx test MathKit
csxx check App
csxx run App
csxx build App --release
```

Open `App/Program.csxx` and replace its contents with `System.Console.WriteLine(MathKitLibrary.Add(19, 23));`. Run `csxx run App` again to print `42`. See the [project format and test conventions](docs/language.md#projects-and-tests) for details.

| Command | Result |
| --- | --- |
| `csxx new [--lib] <directory>` | Create a console application or source library |
| `csxx add <reference> [--project path] [--sha256 hash]` | Reference a local project or pin a source package |
| `csxx pack [path] --version x.y.z [--output dir]` | Package an independent source library |
| `csxx restore [path]` | Fetch missing packages and verify all pins |
| `csxx symbols [path]` | List declarations and source positions as JSON |
| `csxx check [path]` | Check syntax and types without Clang |
| `csxx emit-ir [path]` | Print LLVM IR without debug metadata |
| `csxx build [path] [--release]` | Build a native executable, retaining the IR. Add `--print-path` or `--json` to report the result in 0.30 |
| `csxx run [path] [--release] [-- args...]` | Compile, run and propagate the exit status |
| `csxx test [path] [--release]` | Build and execute the project's native tests |
| `csxx fmt [path] [--check]` | Format the project's own sources or check formatting |
| `csxx doctor` | Check tool versions, native compilation and linking |

A path can be a single `.csxx` file, a `.csxxproj` file or a directory with one project. Omitting the path selects the current directory. The default build writes `bin/Debug/App` and `obj/Debug/App.ll`. Optimized builds use `Release` and `-O2`. Windows executables end in `.exe`.

## Build from source

Install current stable Rust with Cargo and the host tools listed above.

```sh
git clone https://github.com/CSharpX/csharpx-lang.git
cd csharpx-lang
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
csxx doctor
csxx run examples/Hello
```

In PowerShell, use `$env:PATH = "$PWD\target\release;$env:PATH"` for the PATH step. For a persistent local installation, run `cargo install --path . --locked`.

See [Contributing](docs/CONTRIBUTING.md) for tests, [source debugging](docs/CONTRIBUTING.md#debug-a-csharpx-program), benchmarks and packaging. The [editor guide](editors/vscode/README.md) covers VSIX installation, project diagnostics, completion and the standalone language server.

## License

The [Rattle proof components](formal/third_party/rattle/README.md) retain
their Apache-2.0 license and upstream notices.

The [eight-digit parser](runtime/third_party/rust/README.md) adapts Rust's
standard library under its [MIT license](runtime/third_party/rust/LICENSE-MIT).
The [XXH32 implementation](runtime/third_party/xxhash/README.md) adapts
xxHash under its [BSD 2-Clause license](runtime/third_party/xxhash/LICENSE).

[MIT](LICENSE) © 2026 CSharpX contributors. Dependencies retain their respective licenses.
