# CSharpX Examples

This directory contains standalone example projects and reusable package assets. Run any project with `csxx run examples/<Name>` (add `--release` for `-O2` optimization) or run library tests with `csxx test examples/<Name>`.

See the [language guide](../docs/language.md), [memory profiles](../docs/memory.md), and [compatibility matrix](../docs/compatibility.md) for feature boundaries.

## Accelerator experiment

- [TorchMatmul](TorchMatmul/Program.csxx) uses `randn` and `matmul` on two 1024 × 1024 operands.
- [TorchTrain](TorchTrain/Program.csxx) learns a linear function with autograd and SGD.
- [GpuVectorAdd](GpuVectorAdd/Kernels.csxx) runs an independent-lane kernel.
- [GpuTile](GpuTile/Kernels.csxx) fuses scaling, addition and ReLU on a partial tile.
- [GpuReduction](GpuReduction/Kernels.csxx) combines shared memory, a barrier and an atomic add.
- [GpuAtomics](GpuAtomics/Kernels.csxx) checks a contended histogram, fences and atomic return values.
- [GpuPitch](GpuPitch/Program.csxx) copies a padded matrix through a stream and validates row guards.

Use [the GPU driver](../docs/gpu.md) for the device examples.

## Core language & OOP

- [Hello](Hello/Program.csxx) — Minimal `Hello, World!` console program.
- [Collections](Collections/Program.csxx) — `List<T>` and `Dictionary<TKey, TValue>` counting with unit tests.
- [Objects](Objects/Program.csxx) — Inheritance, interface dispatch, and multi-project library tests (`Objects/Store`).
- [Payments](Payments/Program.csxx) — Abstract/virtual overrides, custom exceptions, `ref`/`out`, and `finally` cleanup.
- [Measure](Measure/Program.csxx) — Multi-project geometry library (`Measure/Geometry`), UTF-8 output, and native tests.
- [Primes](Primes/Program.csxx) — Prime sieve benchmark up to 1,000,000 (`78498`).

## Records, LINQ, JSON & CLI apps

- [Json](Json/Program.csxx) — Two-pass native UTF-8 JSON parsing and querying.
- [Analytics](Analytics/Program.csxx) — Native JSON combined with LINQ filtering and aggregation.
- [RewardPoints](RewardPoints/README.md) — Generic sequence inference and single-pass fused array LINQ queries.
- [StockLedger](StockLedger/README.md) — Positional `record` class keys, `readonly record struct` balances, `with`, and JSON output.
- [InvoiceJournal](InvoiceJournal/README.md) — Nested invoice records over a JSON channel with custom account-ID equality.
- [RecordStress](RecordStress/README.md) — Multi-producer generic record batch stress test over a bounded channel.
- [ParcelDesk](ParcelDesk/README.md) — Nested property pattern matching and manifest validation.
- [BatchTotals](BatchTotals/README.md) — JSON Lines streaming through `BlockingCollection<string>` with invariant `N2` formatting.
- [Taskbook](Taskbook/README.md) — Interactive/CLI task manager with file persistence, search, webhook sync, and tests.

## Spans, memory & C ABI

- [Memory](Memory/Program.csxx) — Generic `Swap<T>` and scoped `unsafe` scalar pointers.
- [Native](Native/Program.csxx) — Linking a local C source (`scale.c`) directly into a native executable.
- [AbiProbe](AbiProbe/README.md) — C11 header generation (`csxx emit-header`), struct layout verification (`csxx abi`), and C calls.
- [ByteViews](ByteViews/README.md) — Read-only byte views and checked numeric parsing.
- [ByteSearch](ByteSearch/README.md) — Delimiter search via `IndexOfAnyInRange` and `XxHash32` hashing.
- [FrameInspector](FrameInspector/README.md) — PNG header, CRC32, and checked RGBA16 buffer validation.
- [PacketEditor](PacketEditor/README.md) — In-place packet framing inside bounded `stackalloc` storage.
- [Utf8Fields](Utf8Fields/README.md) — Direct UTF-8 CSV field decoding into `stackalloc int[16]`.
- [LeasedCopy](LeasedCopy/README.md) — Pooled `MemoryPool<byte>.Shared` rental held safely across `await`.

## Concurrency & async I/O

- [Async](Async/Program.csxx) — Basic `async`/`await` execution on isolated worker heaps.
- [Continuations](Continuations/Program.csxx) — Stackless coroutine scheduling across single or multiple workers.
- [Channels](Channels/README.md) — Bounded asynchronous `Channel<T>` backpressure pipeline.
- [BoundedQueue](BoundedQueue/README.md) — Bounded `BlockingCollection<T>` producer/consumer queue.
- [WorkQueue](WorkQueue/README.md) — Multi-worker task queue pipeline with cancellation.
- [AsyncCopy](AsyncCopy/README.md) — `await using` and non-overwriting asynchronous stream copy.
- [FileHash](FileHash/README.md) — Buffered 64 KiB Adler-32 file checksum calculation.
- [BatchReport](BatchReport/README.md) — Concurrent file aggregation with `Task.WhenAll`.
- [ResilientBatch](ResilientBatch/README.md) — `Task.WhenAll`/`WhenAny` timeouts and ordered diagnostics.
- [PairedRequests](PairedRequests/README.md) — Concurrent async HTTP requests with cancellation.
- [Probe](Probe/README.md) — Lightweight async HTTP probe utility.
- [Http](Http/Program.csxx) — Minimal `HttpClient` sample.

## HTTP/HTTPS services & databases

- [Api](Api/Program.csxx) — Minimal sequential HTTP listener.
- [ConcurrentApi](ConcurrentApi/README.md) — Concurrent in-memory HTTP JSON report API with event channel.
- [CapacityApi](CapacityApi/README.md) — Bounded loopback listener with buffer budgets and HTTP 503 shedding.
- [Sqlite](Sqlite/README.md) — Native `System.Data.Sqlite` commands, parameters, and queries.
- [StoreApi](StoreApi/README.md) — Concurrent HTTP/1.1 Keep-Alive CRUD service backed by SQLite WAL.
- [NotesClient](NotesClient/README.md) — Concurrent optimistic-concurrency client for `StoreApi`.
- [InventoryApi](InventoryApi/README.md) — Idempotent SQLite stock reservation service.
- [InventoryClient](InventoryClient/README.md) — Contention and recovery client for `InventoryApi`.
- [OrdersApi](OrdersApi/README.md) — Production-style HTTPS service with async PostgreSQL, JWT auth, rate limits, and graceful drain.
- [ArrivalAudit](ArrivalAudit/README.md) — JSONL arrival audit and summary reporting utility.

## Formal verification

- [VerifiedArithmetic](VerifiedArithmetic/README.md) — Scalar `[Requires]`/`[Ensures]` contracts checked via `csxx prove` (Z3 and Lean 4).
- [VerifiedDispatch](VerifiedDispatch/README.md) — Closed Linux x86-64 ELF binary proof example (`--prove --elf`).

## Reusable libraries & packages

- [Catalog](Catalog/Program.csxx) — Multi-project generic library sample (`Catalog/Collections`).
- [CSharpX.Routing](CSharpX.Routing/README.md) — Reusable HTTP route-matching source library (`CSharpX.Routing.csxxpkg`).
- [Packages](Packages/Demo.Collections.1.0.0.csxxpkg) — Packaged offline `.csxxpkg` archive fixture (`Demo.Collections` 1.0.0).
