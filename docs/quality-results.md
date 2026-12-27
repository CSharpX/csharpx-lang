# 0.42 development build qualification

**Local build of `0.42.0-beta.1`, 27 December 2026. Public release pending.**
The original local run used changes on top of `0f0f020`, subsequently
committed as [254469b](https://github.com/CSharpX/csharpx-lang/commit/254469bc18c7e96b4722fb0e1a1c2a518b59b16d).
Keep its measurements separate from the [native CI run](https://github.com/CSharpX/csharpx-lang/actions/runs/52081812192)
and from any subsequent rebuilds. The public comparison build is the
[pinned 0.37 beta](../tests/sdk/baseline.json). Its downloads and checksums
are separate from this development build.

## What changed

| Milestone | Observable behavior |
| --- | --- |
| 0.38 | Libraries keep their symbols and implicit imports. Immutable arrays snapshot their inputs. An `async ValueTask` method that throws before suspension returns a faulted value. The caller observes the exception at `await`. Tests cover constrained struct calls and both `Result` variants. |
| 0.39 | Disposal and view lifetime checks cover branches, loops and exceptions. Native queue and channel sends transfer ownership even when canceled or rejected. |
| 0.40 | The [compatibility contract](stability.md) fixes expectations for source packages, locks, command output, diagnostics, C calls and editor behavior. |
| 0.41 | [Host checks](soak.md) run the packaged compiler and its examples. They validate task collection, HTTP transfers, service budgets, SQL state and recovery. |
| 0.42 | Direct native worker arguments transfer ownership. A native task result can be taken once. Install, upgrade, rollback, removal, publisher verification and trial scoring have executable checks. |

Existing callers should review the [0.37 migration notes](stability.md#upgrading-from-037).
In particular, use `Task<T>` for native owners. A copyable `ValueTask<T>`
cannot carry them. A struct can satisfy an interface constraint, while
direct assignment to an interface variable reports `CSXX2003`. A
`.csxxlib` still uses the embedded sources. Use source packages for the
proposed stable distribution path.

## Identifying the tested build

Host macOS 26.6.2 arm64, Rust 1.97.1, Apple Clang 21.0.0, Python 3.14.6,
Node 24.23.0, .NET SDK 10.0.405, Lean 4.24.0 and PostgreSQL 17.12.

| Local artifact | SHA-256 |
| --- | --- |
| Apple Silicon SDK ZIP | `40ede715dbda58b9782713c7452e523411980187ef780ef2636f1120c7a63474` |
| Packaged compiler | `14c6cf85978108163b0d516ee76aa2e6d5607cb1a9300bb5f6c3de461d6c513c` |
| VSIX 0.42.0 | `52d759e47617fc1549694b20657f938ec91e40d08a8c134a9a6bb5c4c72bd862` |
| macOS arm64 wheel 0.42.0b1 | `82d376d12a25fa806868f1b107d4c38438bc69755beb38e2a98c009f4a3847c1` |

The first independent rebuild matched five of seven distribution files.
The compiler cache ID included the original paths of the three SDK
remaps. This changed the SDK ZIP and its Python wheel. After normalizing
those inputs, an offline build from a fresh tree matched all seven files
byte for byte on this host, including the Python source distribution,
routing package, VSIX and both installer scripts. [Regression tests](../tests/cache_flags.rs)
check that custom flags and map order still matter. Reproducibility on a
single host does not establish publisher identity.

## Local checks

Each milestone was extracted into a separate directory with an empty
build directory and a separate compiler cache. The last full Cargo run
for each snapshot used the locked dependencies offline.

| Version | Rust unit and integration test binaries | Passed | Failed | Ignored |
| --- | ---: | ---: | ---: | ---: |
| 0.38.0-beta.1 | 103 | 704 | 0 | 0 |
| 0.39.0-beta.1 | 104 | 707 | 0 | 0 |
| 0.40.0-beta.1 | 104 | 708 | 0 | 0 |
| 0.41.0-beta.1 | 104 | 708 | 0 | 0 |
| 0.42.0-beta.1 | 105 | 711 | 0 | 0 |

The rows reuse many tests across versions. Earlier failures and the
reason for the console test change are described below. After the Rust
runs, changes to 0.42 were limited to this report, the tools index and
the release checker and its tests. The Python checks include those changes.

- Formatting, Clippy with warnings denied and workflow lint passed.
- Each SDK from 0.38 through 0.42 passed its packaged example suite.
  The [Roslyn comparison](../tests/compatibility/README.md) gave the same
  results on all five SDKs. There were 193 matching programs in Debug
  and Release, 151 shared rejections and one documented unsupported
  conversion per SDK. All 114 editor tests passed on 0.42.
- Both the thread sanitizer and the combined address and undefined
  behavior sanitizer passed on the native runtime and generated continuation
  fixtures. The [formal suite](../formal/README.md) audited 270 theorems and
  matched 100,624 observations in 18 comparisons. The verified dispatch ELF
  matched the built executable byte for byte and returned 42 under QEMU.
- All 28 Python test scripts for the release and benchmark workflows
  completed, including 211 unit tests. All 14 incremental build scenarios
  matched clean builds. The GC pause and profiled SQLite checks passed.
  An earlier staging run caught an import dependency in the process
  sampler. Loading the release helpers only in the CLI restored the
  standalone StoreApi experiments.
- The website checks built the greeting, five snippets and 16 SDK examples.
  Eight benchmark checks covered frames, query fusion, file copies, logs,
  the listener and StoreApi. Both 0.37 and 0.42 reported four managed
  allocations on the 2,048-header frame fixture. These runs shared the machine with
  other tests. They support correctness checks only.

### Original reproductions

The six packaged compilers each ran the 13 observations from the
[original investigation](roadmap.md#038-work-queue). The pinned beta
reproduced the baseline in all 13. Each of the next five SDKs changed
the same eight observations and retained the other five.

| Program or operation | 0.37 | 0.38 through 0.42 |
| --- | --- | --- |
| Async exception before suspension | `caught` | `returned`, then `caught` |
| Write through public immutable array storage | Prints `1`, then `9` | Rejected with `CSXX2017` |
| Mutate an array after taking its snapshot | Prints `1`, then `9` | Prints `1`, then `1` |
| Library defines `LIB_RELEASE`, consumer omits it | Returns 38 | Returns 37 |
| Library and consumer both define it | Returns 37 | Returns 37 |
| Assign a struct to an interface variable | `CSXX2003` | `CSXX2003` |
| Read a successful `Result<long, long>` and measure its size | 42 and 24 bytes | 42 and 24 bytes |

The matching-symbol library control ran in Release. Every other row
ran in both profiles. The size observation describes this host only.

### Console input regression check

During concurrent builds on this Mac, the initial 0.38, 0.40 and 0.41 replays
hit the timeout for an open pipe ending with a single carriage return.
The original test started its five-second timer immediately after spawning
the executable. In 18 separate probes across 0.38, 0.40 and 0.42, startup
after spawning took up to 5.747 seconds. The longest wait for output after
the child reported readiness and received the carriage return was under
46 microseconds. These observations diagnose the test on this host.

The [test](../tests/runtime_text.rs) now bounds startup independently,
waits for a readiness line and then applies the original five-second
limit with the input pipe still open. This changed only the test.

## Upgrade matrix

The six SDKs from 0.37 to 0.42 form 15 distinct forward upgrades. Every
pair passed on macOS arm64. The [upgrade driver](../tools/verify_upgrade.py)
checked the original inputs, locked packages, eight commands, seven
diagnostic IDs, C layout and calls. Four VSIX and compiler pairings per
upgrade gave 60 language server checks.

For each upgrade, StoreApi and OrdersApi ran once with the examples
shipped by each SDK, then with the previous sources built under cold,
warm and disabled caching. All 60 rollback runs per service passed.
The [recovery checks](../tools/verify_backend_rollback.py) covered an
acknowledged SQLite update after process termination and a canceled
PostgreSQL order after downgrade and replay.

The [bundle test](../tools/verify_bundles.py) used each consumer from
0.38 through 0.42 with every producer from 0.37 through that consumer's
version. All 240 executions passed across two profiles, two sets of
application symbols and three cache settings. The fixtures cover both
bundle schemas.

The SDK, wheel and VSIX were installed, upgraded to 0.42, rolled back
and removed in separate profiles starting with each SDK from 0.37 through
0.41. The VS Code CLI exercised real extension installation. Application
and previous SDK edits were checked after switching versions.

## Native endurance on Apple Silicon

The figures below come from the final run of the SDK identified above.
RSS is sampled process memory, in bytes. Each maximum is the largest
value recorded across the listed modes. The task and StoreApi tests
requested 1,800 seconds **per mode**. The [budgets](soak.md) apply to
each mode independently.

| Workload | Verified work | Peak RSS | Largest RSS growth |
| --- | --- | ---: | ---: |
| Tasks | 1,210,328 rounds with one worker and 1,038,272 with four workers under GC stress | 3,702,784 | 1,245,184 |
| StoreApi | 1,188,000 timed responses in each of normal and stress GC | 6,799,360 | 1,359,872 |
| OrdersApi | 3,600 waves and 61,200 timed responses over 3,609.872 seconds | 8,372,224 | 32,768 |

Both StoreApi databases passed the SQLite integrity and restart checks.
Each ended at sequence 144,161 with the surviving row at revision 18,021.
The write-ahead log peaked at 4,124,152 bytes. OrdersApi logged 61,203
responses including the recovery checks. The PostgreSQL audit found 3,600
canceled orders, quantity 4 and 64 units available. Restart succeeded.
The sampler observed at most four database sessions and zero handle
growth in either service. This macOS OrdersApi run is supplemental.

HTTP tests in both GC modes covered a 12 MiB + 19 byte buffered body, an
18 MiB + 321 byte file, a 10 MiB + 7 byte chunked upload and a 20 MiB
chunked download. They also checked 16 disconnects and overload recovery
at capacities of 1, 2, 4, 8 and 16.

The final task total was 2,248,600 rounds. A separate run of the same SDK
completed 2,239,468 rounds and the same numbers of timed service responses.
The runs are reported separately. These measurements make no throughput
or latency guarantee.

## Other hosts

The Intel SDK ran under Rosetta. The host Clang initially emitted arm64
applications, so the x64 run explicitly selected `-arch x86_64` and checked
the resulting binary headers. The Linux x64 SDK ran under QEMU on Ubuntu
26.04 arm64. The Windows GNU build under Wine used the pinned LLVM-MinGW
toolchain from the installer. Each of these three environments passed 19
execution checks covering the greeting, FrameInspector, C ABI calls and
ownership fixtures across optimization, worker and GC settings. Wine also
passed two compiler input checks and 16 C runtime checks including both
timer paths.
These are supplemental observations. They do not count as native Intel Mac,
Ubuntu 24.04 x64 or Windows MSVC evidence.

### First native CI attempt at 254469b

The [Windows job](https://github.com/CSharpX/csharpx-lang/actions/runs/52081812192/job/161040140720)
passed both 120-second modes for tasks and StoreApi, HTTP recovery
and eight OrdersApi waves. It failed before the upgrade test. The ZIP
fixture used a backslash, which Python normalized on Windows when writing
the archive. The [correction](https://github.com/CSharpX/csharpx-lang/commit/fec233c35b2099e8e0491174c03dbaea253c3624)
preserves the exact test bytes and checks the stored names before any
extraction. This failed attempt cannot qualify a release. Recheck all
platforms on the same corrected revision.

The separate [hosted Windows comparison](https://github.com/CSharpX/csharpx-lang/actions/runs/52082324270)
completed all six captures and four WAL traces at the original revision.
The eight-client write p99.9 rose 108.7% between identical control
builds. The candidate comparisons exceeded the 10% budget for GET p99.9
in one pair (+62.9%) and write p99.9 in the other (+83.6%). Each WAL
trace covered 30,000 writes. The measurements do not establish a stable
latency benefit. Retain the default writer and repeat the
[physical-volume checks](latency.md) before changing the policy.

## Original local release decision

The [release checker](../tools/check_release.py) returned **6 passed,
19 missing, 0 invalid reports**. The local SDK passed tasks, HTTP, StoreApi,
upgrade and installation on Apple Silicon, plus editor installation.
The other three native hosts each need those five SDK checks. The remaining
four requirements are the Linux OrdersApi run, publisher authentication,
public downloads and first-use trials.

The final decision also checks source provenance separately from the 25
workload and distribution requirements. Every native report must identify
the same clean Git revision as the checkout running the checker. This
development tree had local changes at measurement time, so the report
records `source.verified: false`. A source archive without Git metadata can
rehearse the tests but cannot establish the release revision.

Follow the [release rehearsal](release-rehearsal.md) using the same source
revision and host archives. Run the other three native jobs and the
[24-hour Linux OrdersApi trial](backend-stability.md#ordersapi-endurance).
Stage the tested SDKs, wheels, VSIX and routing package. Authenticate
the publisher's manifest with a separately trusted key and verify the
published files. The 0.37 downloads and Homebrew test cover the baseline
only. No new release was signed or published.

The [first-use worksheet](first-use-trials.md) has **0 of 5 participants**.
The prepared-host median is unmeasured. Automated installation checks
cannot fill in those observations. The [1.0 decision](roadmap.md#release-decision)
also requires independent projects, review of blocking defects and 28
consecutive days of observation on a stable candidate.
