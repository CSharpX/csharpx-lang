# CSharpX release roadmap

## Proposed path to 1.0

**28 December 2026.** The [public SDK](install.md) is 0.37.0-beta.1.
The 0.42.0-beta.1 development build and the internal 1.0.0-rc.4 rehearsal
each passed [21 of 25 release checks](quality-results.md). The four
native hosts passed the direct upgrade and rollback. Both builds are
unsigned and remain on hold.

### Next steps after RC.4

1. Complete a continuous [24-hour Linux OrdersApi trial](backend-stability.md#ordersapi-endurance)
   on the selected build. The longest hosted run covered one hour.
2. [Authenticate the manifest](release-rehearsal.md#staging-and-authentication).
   Check the approved downloads, installers and editor in their public channels.
3. Record [five first-use trials](first-use-trials.md) on the matching public
   build across macOS, Linux and Windows. No participants have been recorded.
4. Confirm upgrade and rollback on two independent projects and document
   the [28-day observation period and final checks](#release-decision).
   A change to compiler or runtime behavior restarts the observation period.

The [original estimates](#effort-and-alternatives) cover the full plan
from 0.37. The remaining calendar time depends on the endurance host,
publisher, independent participants and blocker history. Keep the current
parser, exception checks and GC root tracking for 1.0. Their replacements
and the central package registry belong to the longer
[systems architecture plan](systems-roadmap.md).

The proposed 1.0 promise is that a developer can build a native CLI or service,
upgrade the SDK, rebuild the same sources and recover the previous deployment
without losing acknowledged data. Use [FrameInspector](../examples/FrameInspector/README.md),
[StoreApi](../examples/StoreApi/README.md) and [OrdersApi](../examples/OrdersApi/README.md)
as reference workloads. Keep the required paths in these projects within the
stable subset. Provide separate examples for preview features.

### What would be stable

| Surface | Proposed contract through 1.x |
| --- | --- |
| Language and libraries | Publish the supported C# 14 subset in the [compatibility guide](compatibility.md). Cover values, generics, records, constrained calls, spans, tasks, cleanup, collections, file I/O, JSON, HTTP/1.1 and database APIs exercised by the reference projects. Record intentional differences from Roslyn. .NET assemblies, NuGet and MSBuild remain outside the scope. |
| Projects and tools | Preserve documented `.csxxproj` inputs, `.csxxpkg` and `csxx.lock` readers, exit codes, required JSON fields and diagnostic IDs. Freeze core options for `new`, `restore`, `check`, `build`, `run`, `test`, `pack` and `publish`. Allow additive fields. |
| Runtime and hosts | Qualify Managed and the Hybrid buffer, arena, borrowing and disposal APIs on Ubuntu 24.04 x64, Windows x64 and macOS x64 and arm64. Test the documented C interfaces per host. Rebuild the application and its dependencies together. Internal object layouts, compiler caches and the runtime ABI remain version-specific. |
| Explicit previews | Label Freestanding, Kernel, other cross-targets, binary library distribution, generators and experimental proof and optimization modes individually. Document prerequisites and limits. Keep their tests running. Reject unsupported combinations before code generation. |

For each 1.x patch, replay the prior stable source examples and locked dependencies.
Preserve observable behavior, including exception timing, cleanup and numeric rules.
Document corrections to previously incorrect behavior and provide migration examples.
Use minor releases for compatible additions. Deprecate a supported API before
removing it in a later major version.

### Development status through 0.42

| Window | Implemented in the checkout | Qualification status |
| --- | --- | --- |
| 0.38 | Project settings in source bundles, immutable snapshots, faulted async values, constrained interface and Result tests. | The [compatibility guide](compatibility.md) records the boxing limit. Source-free linking and overlapping storage remain outside the contract. |
| 0.39 | Checked borrows and cleanup, native transfers, worker and GC tests, a [transfer model](../formal/NativeTransfer.lean) and allocation measurements. | Both long runs passed native checks, Linux ASan and UBSan, and macOS TSan. |
| 0.40 | [Contract and migration](stability.md), locked graphs, previous-source replays, C calls, CLI and editor checks. | Both builds passed comparisons with the pinned 0.37 SDK on four hosts. |
| 0.41 | Four native CI jobs and [packaged endurance checks](soak.md) with SQL, restart, resource and HTTP validation. | Both GC modes passed for at least 1,800 seconds each per host. The Linux 24-hour run remains open. |
| 0.42 | Single-owner worker results, [installation and rollback](release-rehearsal.md), absolute CLI output paths, signature and public download checks, private trial scoring and a combined report. | Install, upgrade, rollback, removal and a desktop VSIX cycle passed. Publisher, live downloads and independent trials remain open. |
| RC.4 | [Version-only rehearsal](release-rehearsal.md#review-the-rc4-runs) based on the tested 0.42 commit. | The direct four-host upgrade and rollback passed. The [same four checks](quality-results.md#remaining-release-checks) remain open. |

These are engineering milestones. A version in the checkout does not
establish that a public release or its qualification has completed.

### Starting evidence

At `0f0f020`, [CI run 110](https://github.com/CSharpX/csharpx-lang/actions/runs/51839171485)
passed on three native runners. The Apple Silicon SDK was cross-packaged on Intel.
The [Roslyn corpus](../tests/compatibility/README.md) covered 188 matching programs
and 149 shared rejections. Its fixtures had not changed since the 0.34 work.
The independent [first-use worksheet](first-use-trials.md) is blank. The
CI at that revision exercised eight OrdersApi waves and rolled back to
0.29.1. The current workflow also tests the preceding public beta.

### 0.38 work queue

The five cases below were reproduced before the fixes on macOS arm64
with both the installed 0.37 SDK and the starting checkout. The first
three changed observable behavior in accepted programs.

| Priority and area | Observed behavior | Required result |
| --- | --- | --- |
| 1. [Library loading](../src/project.rs) | A library defines `LIB_RELEASE` and returns 37 under that symbol, 38 otherwise. A consumer of its [bundle](../src/csxxlib.rs) returns 38 unless it defines the symbol too. | Preserve the library's choices or reject the combination with a diagnostic. Test both consumers, cold and cached. Keep `.csxxpkg` as the stable distribution path. Require a source-free link test before promoting precompiled `.csxxlib` support. |
| 2. [ImmutableArray](../stdlib/ImmutableArray.csxx) | Writing through public `items` or changing an input passed with `clone=false` changes elements after publication. | Hide mutable storage, copy external inputs and restrict any ownership transfer to trusted internals. Check indexing, channel delivery and scoped workers after an attempted mutation. |
| 3. [ValueTask lowering](../src/functional/iterators.rs) | A throw before the first await skips the caller's next statement. Roslyn returns a faulted value and the caller observes the exception at await. | Compare the order of call, return, await, catch and finally against Roslyn. Cover synchronous completion, suspension and cancellation. |
| 4. [Struct interfaces](../src/sema/interfaces.rs) | The constrained generic case passes. Assigning `new Distance(42)` to an `IMetric` local reports `CSXX2003`. | Specify conversion, copying and lifetime rules. Either match the Roslyn result of 42 with escape tests or record the rejection in `unsupported` and limit the advertised guarantee to constrained calls. |
| 5. [Result storage](../stdlib/Result.csxx) | `Result<long, long>` uses two payload fields and a tag, 24 bytes on the measured host. | Test Ok and Error, copies, GC roots and exhaustive matches. Keep layout private. Require target-specific layout and reference safety tests before claiming overlapping storage. |

**Original ten-day plan.** Days 1–2 add the five reproductions to the
[systems](../tests/phase1_systems.rs), [async](../tests/phase3_async_generators.rs)
and [toolchain](../tests/phase4_toolchain_proofs.rs) suites. Use the differential
runner for standard C# cases. Days 3–5 address library configuration and array
aliases. Days 6–8 address exception timing. Days 9–10 run the three host jobs,
review the two remaining contracts and revise the estimate using actual effort.
Reserve the rest of 0.38 for fixes, regression coverage and documentation.

### Milestones and acceptance criteria

These are the original estimates and acceptance criteria for the full
sequence. The [qualification report](quality-results.md) tracks completed
work. Keep unrelated language and runtime extensions off the release path.

| Window | Engineering hours | Evidence required to advance |
| --- | ---: | --- |
| 0.38 · Correctness | 90–150 | Resolve all five cases above. Add matching and rejection cases for each new stable language rule. Update the reference, examples and editor diagnostics together. No unexplained Debug, Release or cache-dependent differences. |
| 0.39 · Ownership and async | 90–150 | Exercise `Move`, dispose, span escape, exception cleanup, cancellation and worker transfer on normal and failing paths with one and four workers. Run normal and forced GC, applicable sanitizers and existing formal checks. Require deterministic outcomes and zero unexplained findings. Measure allocations before claiming zero allocation. |
| 0.40 · Compatibility freeze | 60–120 | Publish the 1.x contract and migration guide. Rebuild the previous SDK's reference sources unchanged or document each beta migration. Compare clean, warm and `--no-cache` results. Check [locked restore](packages.md), [C ABI fixtures](native-abi.md), CLI JSON, diagnostic IDs and LSP behavior. Add these comparisons to CI. |
| 0.41 · Native qualification | 60–120 | Run each of the four packaged SDKs on matching hardware. Complete the [task](soak.md) and [backend](backend-stability.md) runs for 1,800 seconds per GC mode on each host. Exercise large HTTP transfers, disconnects and overload recovery. Run the Linux x64 [OrdersApi endurance trial](backend-stability.md#ordersapi-endurance) for 24 hours, including restart and SQL audit. |
| 0.42 · Release rehearsal | 60–120 | Verify publisher signatures, installer and editor compatibility, clean install, upgrade from the previous beta, [rollback](../tools/verify_backend_rollback.py) to that beta and removal. Test the published channels. Complete [five independent trials](first-use-trials.md) across three OS families with at least four unaided successes and a median of at most five minutes for prepared hosts. Report sample sizes and failures. |
| 1.0.0-rc.N · Stabilization | 60–90 during 4–6 calendar weeks | Freeze features. Repeat qualification on the candidate, run two independent projects through an upgrade and rollback, resolve all release blockers and complete the observation period below. |

For [OrdersApi](backend-stability.md#ordersapi-endurance), check the existing
limits of 128 MiB sampled RSS, 24 MiB growth, 32 additional handles and eight
database sessions. Require a verified restart and an independent SQL audit.
Record WAL growth, verified responses and recovered writes separately for SQLite.
Keep the [Windows latency experiments](latency.md)
open until the physical-volume repeats pass. Withhold throughput and tail-latency
claims for unqualified configurations. Data loss or a failed recovery blocks release.

### Release decision

The release owner records a pass, failure or missing result for each gate with
the commit, SDK digest, host, tool versions, command and evidence link. Missing
required evidence blocks promotion. Preserve a failed attempt alongside its rerun.

- [ ] No known wrong-code, data-loss, memory-safety or ownership defect in the stable subset. No unresolved compiler crash, deadlock, broken upgrade or installation failure on a supported path.
- [ ] CI, native qualification, signing, rollback and independent use all pass. Test the actual SDKs. An empty group of prepared hosts leaves the time target unmeasured. Report unsupported targets and preview risks in the release notes.
- [ ] Two independent projects upgrade and roll back successfully with their own dependencies, application data and deployment procedures. Record the exact builds and results separately from the repository examples.
- [ ] Observe 28 consecutive days on a candidate without a blocking defect. A compiler, runtime or behavior change starts a new candidate and resets this period. Repeat affected trials after installer or onboarding changes.
- [ ] Review the final diff against the candidate. Allow only version and release metadata changes. Rebuild and recheck the final artifacts, including native runs, signatures and rollback. Bind the tag, CI evidence, download manifest and checksums to the final revision. Keep the previous SDK available and ship corrections as new versions.

### Effort and alternatives

The original plan assumed one maintainer contributing 30 focused hours per week. The five beta
windows total **360–660 hours** or **12–22 weeks**. Candidate work fits
inside another **4–6 weeks**, giving **16–28 weeks** for the proposed scope.
At 15 hours per week that becomes **28–50 weeks**. Scale engineering work by
available time and retain the observation period. For the RC, take the longer
of the engineering time and the calendar window at each end of the range.
The low end assumes localized fixes and one qualification pass. The high end
allows for changes across compiler passes, runtime fixes and host-specific
retesting. Both assume access to hosts, signers and participants, and exclude
an RC restart. Track observed engineering hours separately from external
waits. A major redesign needs a new estimate.

Keeping the original [systems milestones](systems-roadmap.md#milestone-matrix-and-acceptance-gates)
before 1.0 would add an estimated **32–56 engineering weeks** at the same pace,
for **48–84 weeks** overall. The estimates for these replacements carry
more uncertainty than the beta work.

| Additional work | Weeks at 30 hours | Evidence before switching defaults |
| --- | ---: | --- |
| [Parser](../src/parser.rs) replacement | 8–14 | Run both frontends on the corpus and reference projects. Check valid output, malformed input recovery and editor source ranges. |
| [DWARF and SEH](../src/llvm/exceptions.rs) | 8–14 | Verify cleanup order across nested throws, async boundaries and callbacks on Unix and Windows. Compare generated code against the existing exception checks. |
| [GC stack maps](../src/llvm/gc.rs) | 6–10 | Compare root sets with shadow stacks at collection points. Repeat stress, unwinding and heap-transfer tests. |
| Signed registry | 4–8 | Verify publisher identity, rotation, rollback and offline locked restores using staged packages. |
| Libraries, proofs and integration | 6–10 | Exercise source-free linking, ownership models, FrozenDictionary, additional SIMD families and generator packages in real consumers. |

Change unwinding and root discovery separately so each has a working baseline.
Repeat the native and release gates on the resulting implementation. Other ideas in
the [design inventory](design.md#roadmap), such as HTTP/2, need separate estimates.

## Public beta milestones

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
| 0.29.1 preview | Check the [physical Windows volume](windows-store-0291.md) under a fixed arrival rate, require durable writes and compare mixed read and write tails separately. Test [record keys and copies](../examples/StockLedger/README.md), [generic record arrays and custom members](../examples/RecordStress/README.md), [delegating constructors, fields, custom equality and nested JSON](../examples/InvoiceJournal/README.md), generic reference equality, GC roots across suspension and cleanup of dropped string channel reads. |
| 0.30 development | Check [scalar method contracts and runtime models](proofs.md) alongside native tests. Compare [nested property patterns](../examples/ParcelDesk/README.md), [positional matches, blocking waits and invariant number formatting](../examples/BatchTotals/README.md) against Roslyn, run a [native executable outside its project](first-run.md), check [Windows mixed traffic and fixed arrivals](windows-store-030.md), and inspect [WAL and queue overlap](../benchmarks/store-arrivals/wal-queue.md). Collect [independent first-use trials](first-use-trials.md) and meet the platform gates below before considering a beta. |
| 0.31 development | Parse [UTF-8 fields](utf8-parsing.md) over [scalar spans](byte-views.md), optimize [checked loops](bounds-checks.md), and compare [request logs](../benchmarks/workload-span/README.md) with the same source on 0.30 and optimized Rust. Replay [formal models](../formal/README.md) and native differential cases. The existing durability and beta gates still apply. |
| 0.32 development | Add [byte searches and XXH32](byte-views.md#searching-and-parsing-byte-spans), improve dictionary lookup, [inline small calls and simplify guarded indexing](codegen32.md). Compare [serial and parallel log readers](../benchmarks/workload-vector/README.md) with Rust. Check [Lean models](../formal/README.md) and measure StoreApi GET and durable write tails independently. |
| 0.33 development | Compare [eight-worker scheduling](../benchmarks/workload-vector/multicore.md) with optimized Rust. Validate [LLVM call graph decisions](codegen33.md), [GC budgets](gc-pause.md) and [worker startup](tasks.md#starting-workers). Measure [durable WAL traffic](../benchmarks/store-arrivals/burst-window/README.md) on a physical Windows volume. Check [models](../formal/README.md) against native code and keep the latency gates independent. |
| 0.34 development | Compare [worker-local log readers](../benchmarks/workload-vector/throughput.md) with optimized Rust. Check [binary reads](byte-views.md#reading-a-little-endian-word), [task array reuse](gc-pause.md) and [durable queue draining](latency.md#testing-queue-draining-in-034) against [Lean models](../formal/README.md) and native workloads. Keep the Windows latency and recovery gates open until both periods pass. |
| 0.35 public beta | Consolidate production C# 14 types (`T?`, `decimal`, narrow scalars, `struct` methods, top-level functions, `ImplicitUsings`), `.NET`-familiar CLI (`new`, `clean`, `publish`, `watch`, SemVer `csxx.lock`), automatic 512 MiB build-cache eviction, managed stack traces and DWARF/PDB local symbols, [C FFI 2.0](native-abi.md), [HTTP/SSE/WebSocket reactor](http-server.md), 10-target AOT, LSP refactoring, and verified SDK/Homebrew/WinGet/Python wheel releases. Continue collecting [independent first-use trials](first-use-trials.md). |
| 0.36 public beta | Ship [three selectable memory profiles](memory.md) (`Managed`, `Hybrid` `NativeBuffer<T>`/`NativeMemory`, and `Freestanding --no-gc`), target-aware `#if` conditional compilation & `<DefineConstants>`, `OperatingSystem`/`RuntimeInformation`, `[DllImport(..., SetLastError = true)]`, [Native AOT Windows COM Interop](native-abi.md) (`[ComImport]` & `new IComInterface()`), expanded C# 14 & BCL (`Random.Shared`, `BitOperations`, `Convert`, `Queue`/`Stack`/`PriorityQueue`), raw `System.Net.Sockets`, cross-platform `System.IO.Pipes`, interactive streaming `Process.Start`, zero-copy `MemoryMappedFile`, `FileInfo`/symlinks/`UnixFileMode`/`FileStream.Lock`, and Windows `Microsoft.Win32.Registry`. |
| 0.37 public beta | Remove the 8 MiB HTTP body limit across [HttpListener](http-server.md) and [HttpClient](http-async.md) (`int.MaxValue` ~2 GiB budgets, incoming chunked uploads, zero-buffering `HttpResponseStream` / `SendFileAsync`, and `ByteArrayContent`); deliver zero-boxing `struct : IInterface` & `static abstract`, `O(1)` fat-pointer vtables, `Option<T>` / `Result<T, TError>` with exhaustive `switch` (`CSXX2036`), generalized `Span<T>` / `ref struct` / `scoped`, `[MustDispose]` linear RAII (`CSXX2034` / `CSXX2035`), zero-`libc` `Kernel` (`--bare-metal`) runtime & bare-metal/UEFI targets, `[StructLayout(LayoutKind.Explicit)]` / `[InlineArray(N)]` / `Volatile`, hardware `Vector128<T>` / `Vector256<T>` SIMD, `ValueTask<T>`, `yield` & `IAsyncEnumerable<T>`, `NativeArena`, `ImmutableArray<T>`, `Task.RunScoped`, `<SourceGenerator>` & `JsonSerializerContext`, `.csxxlib` / ThinLTO / PGO / `--sanitize` / `csxx fuzz`, LSP semantic tokens / inlay hints / code actions, and Z3 `struct` & `Span<T>` proofs. |

## Systems architecture progression (0.37–1.0)

The [systems architecture plan](systems-roadmap.md) retains the original four
phases and their target versions. The [0.38 work queue](#038-work-queue)
documents the 0.37 starting point. See [what changed](quality-results.md#what-changed)
for the subsequent fixes and current limits.

## Evidence required for beta

- Test at least five independent developers across the three operating systems. The proposed target is four independent successful first runs and a median of at most five minutes when prerequisites are installed. Measure setup separately. Automated CI cannot supply these usability results.
- Have users locate and run the native binary outside the project, diagnose an editor error, rebuild, run tests and reproduce a benchmark. Verify that they can identify unsupported C# syntax and library differences.
- Verify isolation, task transfer, cancellation, exception recovery and sustained memory use. Report native resources and RSS separately from managed heaps. Track full heap sharing separately from the [Freestanding profile](memory.md).
- Keep the [compatibility corpus](../tests/compatibility) versioned. Distinguish comparisons, intentional rejections and known differences. Keep new constructs behind diagnostics until their acceptance and escape tests pass.
- Verify fresh installation, upgrade, removal and rollback against actual published packages. Bind the tag, CI run, SDKs and website to one SHA. Retain old versions and checksums. Fix a published binary with a new version.
- Validate accessible navigation, mobile and dark mode, static fallback, documentation search, version switching and the public links. Keep failed or unmeasured results separate from successful results.

See the [compatibility guide](compatibility.md) and [implementation inventory](design.md#roadmap) for the beta feature set. A release date and production support policy remain open.
