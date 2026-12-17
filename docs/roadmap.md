# Road to a public beta

This is a dependency plan. Versions describe evaluation windows. Passing the acceptance checks determines what ships.

| Window | Work and acceptance criteria |
| --- | --- |
| 0.19 alpha | Ship reproducible [log measurements](log-performance.md), [per-heap accounting](gc-profile.md), checked native SDKs, first-run tools, local persistent HTTP and a public site. Keep installation, diagnostics and differential testing in every later milestone. |
| 0.20 | Exercise [checked and unsigned arithmetic](numerics.md) and [array-backed read-only byte views](byte-views.md) with [FrameInspector](../examples/FrameInspector/README.md). Require overflow-safe bounds checks, owner liveness and rejected escapes. |
| 0.21 | Exercise [writable byte views](byte-views.md), overlapping copies and bounded `stackalloc` with [PacketEditor](../examples/PacketEditor/README.md). Verify escape diagnostics, pre-suspension lifetimes and GC roots. Check [scalar C prototypes and host record layouts](native-abi.md) on every SDK host. |
| 0.22 | Verify [byte memory and pools](byte-memory.md) and [I/O leases](stream-memory.md) with [LeasedCopy](../examples/LeasedCopy/README.md). Test queued and in-flight cancellation, partial operations, close conflicts, double disposal, GC and pool limits. Keep monitoring the file-worker queue. |
| 0.23 | Measure [capacity and latency](listener-capacity.md) with scheduled arrivals. Verify [request timing](listener-profile.md), [buffer limits](http-server.md#buffer-budgets) and [overload recovery](../examples/CapacityApi/README.md). Compare platform readiness APIs only against a verified baseline, including slow clients and cancellation. |
| 0.24 | Verify [sequence result inference](generic-inference.md), checked integer sums, callback order, re-enumeration and [immediate array query fusion](functions.md#immediate-array-queries). Compare [IR, allocation counts and whole-process timing](../benchmarks/linq-pipeline/README.md) with fusion disabled and with a hand-written loop. |
| 0.25 | Version editor snapshots and [cache compilation and linking](incremental-builds.md). Compare [incremental builds](../benchmarks/incremental-build/README.md) against clean diagnostics, symbols, IR and native results. Track completion and save-to-diagnostic latency separately. |
| 0.26 | Test [backend stability](backend-stability.md) with concurrent stock reservations and a sustained SQLite service. Track WAL growth and [writer latency](performance.md#sqlite-writer-reuse-in-026). Bound process-wide cache retention and measure whole-service GC activity. Verify crash recovery, GC accounting, process memory and handles on every SDK host. |
| 0.27 | Exercise [pooled PostgreSQL](postgres.md), transaction recovery, [HTTPS](http-server.md#https), [authentication and logs](middleware.md) in [OrdersApi](../examples/OrdersApi/README.md). Require [sustained verification](backend-stability.md#ordersapi-endurance) and compare [Windows tail latency](latency.md) without relaxing durability. |
| 0.28 | Verify [asynchronous PostgreSQL](postgres.md), pool waits and cancellation under contention. Exercise [service controls](service-operations.md), scoped authentication and monitoring with one worker. Correlate [Windows tail latency](latency.md) with database and client samples. Require fresh endurance evidence per revision. |
| 0.29 development | Measure [Windows write tails](latency.md) with alternating pairs, fixed-rate inserts and same-process SQL intervals. Test background checkpoints under pinned snapshots and limited worker capacity. Verify [read-only ingress](service-operations.md#verify-a-read-only-deployment) separately from authenticated writes. Extend real project trials and sustained workloads on each advertised host. Review numeric semantics, ABI boundaries, diagnostics, remaining Roslyn differences and rollback procedures. |
| 0.29.1 development | Check the [physical Windows volume](windows-store-0291.md) under a fixed arrival rate, require durable writes and compare mixed read and write tails separately. Test [record keys and copies](../examples/StockLedger/README.md), generic reference equality, GC roots across suspension and cleanup of dropped string channel reads. |
| 0.30 candidate | Consider a beta only after independent first-use trials, reproducible measurements and the platform gates below. |

## Evidence required for beta

- Test at least five independent developers across the three operating systems. The proposed target is four independent successful first runs and a median under five minutes when prerequisites are installed. Measure setup separately. Automated CI cannot supply these usability results.
- Have users locate and run the native binary outside the project, diagnose an editor error, rebuild, run tests and reproduce a benchmark. Verify that they can identify unsupported C# syntax and library differences.
- Verify isolation, task transfer, cancellation, exception recovery and sustained memory use. Report native resources and RSS separately from managed heaps. Full heap sharing and a freestanding runtime remain open design work.
- Keep the [compatibility corpus](../tests/compatibility) versioned. Distinguish comparisons, intentional rejections and known differences. Keep new constructs behind diagnostics until their acceptance and escape tests pass.
- Verify fresh installation, upgrade, removal and rollback against actual published packages. Bind the tag, CI run, SDKs and website to one SHA. Retain old versions and checksums. Fix a published binary with a new version.
- Validate accessible navigation, mobile and dark mode, static fallback, documentation search, version switching and the public links. Keep failed or unmeasured results separate from successful results.

The current [compatibility guide](compatibility.md) and [implementation inventory](design.md#roadmap) record what is available. This roadmap makes no beta date or production support commitment.
