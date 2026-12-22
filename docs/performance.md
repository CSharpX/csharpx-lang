# Native performance measurements

The [0.34 results](../benchmarks/workload-vector/throughput.md) include
four complete million-row comparisons with optimized Rust, followed by
inline 1–9 digit [UTF-8 span decoding](utf8-parsing.md), guarded struct and
reference [bounds-check elimination](bounds-checks.md), and block-level ASCII
stream validation that bring both the `span` byte reader and single-threaded
`text` line reader to parity with or ahead of `-O2` Rust. See
[task array reuse](gc-pause.md#measurements-in-034) for the separate pause
and allocation-throughput experiment.

The [0.33 comparison](../benchmarks/workload-vector/multicore.md) checks
eight workers under two partition policies. It includes an unchanged
0.32 program and the same 0.33 binary with serialized worker starts.
Measure [per-heap GC pause feedback](gc-pause.md) separately. The
[durable writer protocol](../benchmarks/store-arrivals/burst-window/README.md)
uses fixed arrivals, mixed traffic and a separate timer trace.

The [0.32 comparison](../benchmarks/workload-vector/README.md) measures
one reader and eight partitions separately. It includes compiler controls
for [inlining and bounds checks](codegen32.md) and a previous-compiler
run of the same source.

The [0.31 request log comparison](../benchmarks/workload-span/README.md)
checks the same program across compilers, disables the array optimization
as a control, and includes both reusable line and block readers in Rust.
See [UTF-8 parsing](utf8-parsing.md) for the CSharpX API and its limits.

The 0.11 and 0.14 runtime changes target streaming text programs. The
[request log benchmark](../benchmarks/workload/README.md) reads tab-separated
records, parses numbers, groups requests and writes per-route summaries.
Its Python reference checks every output row.

## SQLite writer reuse in 0.26

[StoreApi](../examples/StoreApi/README.md) now reuses a private SQLite
connection on one asynchronous writer task. Previously each admitted
mutation opened a new connection. A one-slot channel still serializes
writes. Readers continue to open independent connections. The primary
question is whether avoiding the repeated open improves throughput and
median latency without losing data or substantially increasing tail latency.

The [paired runner](../benchmarks/store_compare.py) compiles both sets of
application and routing sources with **one** compiler and `--release
--no-cache`. Pass an extracted previous SDK or checkout as the baseline.
The following example uses commit `577b36f` (0.26.0-alpha.1) and a fresh
directory for its source files.

```sh
cargo build --locked --release
mkdir -p target/store-baseline
git archive 577b36f examples/StoreApi examples/CSharpX.Routing | tar -x -C target/store-baseline
python3 -B benchmarks/store_compare.py --baseline target/store-baseline --output target/store-8.json
python3 -B benchmarks/store_compare.py --baseline target/store-baseline --clients 32 --slots 64 --records 1024 --output target/store-32.json
```

Each client uses Keep-Alive to create, edit, read and delete its own notes.
Each sample starts a new service on a fresh database, warms it with eight
requests per client and verifies every response, the final sequence, empty
table and database integrity. The measured interval starts at the client
barrier and ends when the last body arrives. It includes client scheduling
and ID extraction. Startup, warm-up, final checks and shutdown are excluded.

These are medians of 12 alternating rounds per build on an Apple M5 Pro,
macOS arm64, comparing the application at `577b36f` with `a4c3d00`
using the 0.26.0-alpha.2 compiler, Apple Clang 21.0.0, Python 3.14.6 and
four workers. These measurements predate the affected-row checks for
silently skipped writes. The 8-client samples use 32 slots and
2,048 measured calls each. The 32-client samples use 64 slots and 4,096
calls each. Latency columns are medians of the per-round percentiles in ms.

| Clients | Writer | Requests/s | P50 | P95 | P99 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 8 | Open per mutation | 14,943 | 0.596 | 0.775 | 1.0305 |
| 8 | Reuse in one task | 18,081 | 0.408 | 0.743 | 1.0751 |
| 32 | Open per mutation | 14,845 | 2.614 | 3.246 | 4.5602 |
| 32 | Reuse in one task | 18,296 | 1.522 | 3.573 | 4.8018 |

Throughput rose by 21–23% and median latency fell in both cases. P99 rose
by 4–5% and the 32-client P95 rose by 10%. The write queue and storage
latency remain deployment concerns. Measure on the target filesystem with
the expected concurrency. These closed-loop results describe one local
workload. Use [scheduled arrivals](listener-capacity.md) to study overload.

## Small-object reuse in 0.26

Run the [GC reuse comparison](../benchmarks/gc_reuse.py) on macOS or Linux.
It builds the request-log aggregator in Release twice, first on the main
heap and then with the aggregation body inside one `Task.Run`. Within each
pair, it uses the same executable and changes only the heap's free list
budget. Each setting receives one warm-up. Measured rounds alternate order.
The harness checks all 128 output groups against a Python oracle. It measures
whole processes including startup and exit with profiling off, then takes
a [summary profile](gc-profile.md) per setting in a separate run.

```sh
cargo build --release --locked
python3 benchmarks/gc_reuse.py --compiler target/release/csxx --rows 100000 --rounds 12 --output target/gc-reuse.json
```

One local macOS arm64 run with Apple Clang 21.0.0 and 0.26.0-alpha.1 used
100,000 rows (3,342,792 bytes) and 12 measured runs per setting.

| Owner | Free list budget | Median elapsed | Median peak RSS | Logical allocation | Bytes reused |
| --- | ---: | ---: | ---: | ---: | ---: |
| Main | 0 | 17.800 ms | 2,816 KiB | 20,921,573 B | 0 |
| Main | 1 MiB | 14.231 ms | 2,864 KiB | 20,921,573 B | 19,505,389 |
| One task | 0 | 18.014 ms | 2,848 KiB | 20,922,133 B | 0 |
| One task | 64 KiB | 17.673 ms | 2,848 KiB | 20,922,133 B | 1,244,756 |

The main heap already enabled reuse by default in 0.25. The worker
reused about 6% of logical allocation bytes. Its elapsed time ranges
overlapped across settings, so this run gives limited evidence of a
worker speedup. Task reuse remains opt-in. Measure again on the target
host and service before changing a budget.

## SQLite, connection reuse and task GC in 0.19

Build a Release compiler or use its absolute path from an extracted SDK.
The task comparison also needs a 0.18 compiler. On Windows, append `.exe`
to the paths of native executables.

```sh
python3 benchmarks/task_gc.py --baseline /path/to/0.18/bin/csxx --compiler target/release/csxx --output target/gc.json
python3 benchmarks/store_api.py --compiler target/release/csxx --clients 64 --slots 128 --records 256 --output target/store.json
target/release/csxx build examples/StoreApi --release
python3 tools/verify_connections.py examples/StoreApi/bin/Release/StoreApi --slots 128 --workers 1 --stress
python3 tools/verify_connections.py examples/StoreApi/bin/Release/StoreApi --slots 1024 --rounds 8
```

- [Task GC](../benchmarks/task_gc.py) retains 8,192 objects across 4,096
  sequential awaits and checks every result and retained field. It runs
  the same Release program with one worker, one warm-up and six alternating
  measured rounds per compiler. The reported GC counters cover the managed
  main heap only. The timing includes startup, validation and exit.
  Use this workload to assess the cost of repeatedly scanning live objects.
- [StoreApi](../benchmarks/store_api.py) alternates explicit close and
  Keep-Alive in one Release build. The command above runs six rounds
  with 64 clients, 128 slots and four workers. Each round per mode starts
  with a fresh database, warms up with 256 requests and measures 1,024
  operations. Each record requires POST, PUT, GET and DELETE. The script
  checks every response, socket reuse and SQLite integrity. It includes
  the time to read each generated ID. Local storage and client scheduling
  can dominate this workload. Compare both latency and socket counts.
- [Connection checks](../tools/verify_connections.py) exercise concurrent
  open sockets, idle pool capacity and blocked senders. They verify behavior
  independently of timing. The largest run needs enough descriptor capacity
  in both processes. It uses the health endpoint for the repeated requests.
  See the [listener guide](http-server.md#persistent-connections) for limits.

## Concurrent services and task groups in 0.18

Build a Release compiler or pass a path to an extracted SDK. Use a quiet
host, keep the worker count fixed and retain the JSON reports for comparison.

```sh
python3 benchmarks/concurrent_api.py --compiler target/release/csxx --requests 512 --output target/api.json
python3 benchmarks/channels.py --compiler target/release/csxx --workers 1 --output target/channels.json
python3 benchmarks/task_groups.py --compiler target/release/csxx --baseline /path/to/0.17/bin/csxx --output target/groups.json
```

- [ConcurrentApi](../benchmarks/concurrent_api.py) alternates one and
  eight request slots in the same native executable. It checks every JSON
  summary and report ID. These numbers include the cost of the Python
  clients, loopback connections and parsing. They compare concurrency
  settings within 0.18.
- [Channels](../benchmarks/channels.py) compares direct asynchronous
  operations, readiness notifications and a `BlockingCollection` retry
  loop with `Task.Delay(1)`. The polling interval is part of this comparison.
  A large speedup here cannot be extrapolated to all scheduler workloads.
- [Task groups](../benchmarks/task_groups.py) compiles the same program
  with two SDKs. Each process observes eight tasks and repeatedly groups
  them with `WhenAny` and `WhenAll`. It checks the winning handle and
  checksum. Two warm-ups precede 12 alternating runs per version. The
  timer includes launch and exit. This isolates the already-completed
  case. Tasks still in flight need the notification graph.

## File copy strategies in 0.17

[The transfer benchmark](../benchmarks/transfers.py) compiles three Release
programs on macOS or Linux. Each opens the same input, creates a new destination,
prints its final length and awaits disposal. After every process exits, the
driver checks the output SHA-256 against the original before deleting the copy.

```sh
cargo build --release --locked
python3 benchmarks/transfers.py --output target/transfers.json
```

Each run uses one compute worker and one file worker. The default payload
contains 64 MiB of repeated byte values followed by a three-byte tail.
After one warm-up per program, the driver rotates through all six program
orders. It records elapsed time including startup, copy and cleanup along
with the child's peak RSS. It excludes input creation and validation.

| Transfer strategy | Job submissions for the transfer |
| --- | --- |
| `Sync` | `CopyTo` runs on the caller. |
| `Async` | `CopyToAsync` submits one file job for the entire copy. |
| `Loop` | A 64 KiB buffer and separate `ReadAsync` and `WriteAsync` calls submit a job per operation. |

Use the loop when the application needs to inspect each block. The single
copy job avoids repeated scheduling but occupies one file worker until it
finishes. This short test uses the filesystem cache and excludes a durable
storage barrier. It cannot determine the throughput of a production disk
or the responsiveness of a service under contention.

## Binary file memory use in 0.16

The [stream benchmark](../benchmarks/streams.py) builds the
[FileHash CLI](../examples/FileHash/README.md) twice in Release mode.
One build reads from `File.OpenRead`. The other wraps `File.ReadAllBytes`
in a `MemoryStream`. Both use the same 64 KiB working buffer and checksum
loop. The driver writes a repeating sequence of byte values 0 through 255,
then checks every result against Python's `zlib.adler32`.

Run on macOS or Linux from a source checkout.

```sh
cargo build --locked --release
python3 benchmarks/streams.py --compiler target/release/csxx --output target/streams.json
```

Each size gets one warm-up per binary. Six measured pairs alternate the
launch order. The driver records wall time from spawn through exit and
per-process peak RSS from `wait4`. These are medians from one 0.16
development build on macOS 26.6.2 arm64 with Apple Clang 21.0.0.

| Input | Stream peak RSS | Whole-file peak RSS | Stream elapsed | Whole-file elapsed |
| --- | ---: | ---: | ---: | ---: |
| 1 MiB | 1.55 MiB | 2.58 MiB | 3.06 ms | 3.11 ms |
| 64 MiB | 1.55 MiB | 65.59 MiB | 74.93 ms | 81.62 ms |

Peak RSS stayed flat in this streaming example. A whole-file read retains
the entire result array. The input is likely in the host file cache, and
other tests were running on the machine. The elapsed times include startup
and checksum work and cannot predict cold disk throughput.

## Runtime changes

- `Console.ReadLine()` holds the stream lock for one complete call. When
  standard input is a regular file, the runtime reads 16 KiB blocks and
  scans for LF in blocks without CR. It joins lines that span refills before
  validating UTF-8, including scalars split across block boundaries. A CR
  followed by LF in the next block still counts as one line break.
- Terminals, pipes and programs with linked C sources keep the original
  stdio path. A 512-byte stack buffer covers short UTF-8 lines. A lone CR
  finishes a line immediately, even on an open pipe. A linked C function
  can read from stdin between consecutive calls to `Console.ReadLine()`.
  The Windows console keeps its UTF-16 conversion path.
- UTF-8 validation skips full words of ASCII with bounded `memcpy` reads.
  Non-ASCII input still goes through scalar validation. `Split` saves up to
  16 delimiter positions while counting fields. Longer records continue the
  search from the last saved boundary. One-byte separators use a direct
  `memchr` loop. ASCII slices already have a known UTF-16 length.
- One to nine unsigned decimal digits always fit `int` and `long`. The
  parser checks for a complete digit sequence of this length first. Other
  inputs take the full path with optional whitespace, sign and overflow
  checks. Embedded NULs and invalid suffixes still fail, and `TryParse`
  clears its output on failure.
- The main thread can reuse swept strings, arrays and instances up to
  128 bytes in size. The free lists match exact allocation sizes and retain
  at most 1 MiB of allocation payloads including object headers. Reuse clears
  the full allocation except when copying a validated string. That path
  clears the header and writes every payload byte plus the NUL terminator
  before a GC safepoint. Arrays and instances receive fresh identities.
  [Worker reuse](gc-profile.md#controlling-small-object-reuse) is opt-in
  and limited to one uninterrupted run of a task. Resource handles and GC
  stress mode bypass reuse. GC byte counts describe the managed heap. RSS also includes retained
  blocks, allocator overhead, executable pages and other resident memory.

In 0.32 string keys use XXH32 over UTF-8 bytes. A heap string caches
a nonzero result in its unused identity word with relaxed atomic loads
and stores. Zero hashes and read-only literals recompute. The hash is a
lookup aid. A match still requires exact length and content equality.
Bucket selection uses a mask for power-of-two capacities and remainder
otherwise. Integer and Boolean keys compare directly inside a bucket,
avoiding a separate hash-array read. Applications must synchronize
mutations of a shared dictionary.

## Reproduce

```sh
cargo test --locked --test runtime_text --test text --test io
python3 tools/verify_tasks.py --sanitize address
python3 tools/verify_tasks.py --sanitize thread
python3 benchmarks/workload.py --rows 100000 --rounds 12 --output results.json
```

The native heap test exercises lifetime, zeroing across object kinds and the
retention cap with reuse enabled. It repeats under `CSXX_GC_STRESS=1`, which
releases dead storage at every collection. Keep stress mode off for timing.

To isolate the runtime effect, compile the same request-log LLVM module from
commit `ff571b9` twice with Clang `-O2`, changing only `runtime/csxx.c`.
A local macOS arm64 comparison with Apple Clang 21.0.0 used 100,000 rows
(3,342,792 bytes), one warmup per binary and 12 alternating whole-process
samples per build. The baseline median was 59.75 ms and the revised runtime
median was 20.11 ms. Median peak RSS measured 2,736 KiB and 2,752 KiB
respectively. These results apply to that host, module and input. Use the
full benchmark above to include changes in the compiler and standard library.

## 0.14 text measurements

On macOS 26.6.2 arm64 with Apple Clang 21.0.0, the 100,000-row input
(3,342,792 bytes) from `benchmarks/workload.py` was redirected from a
regular file. Each pair of builds had two warm-ups and 24 measured runs
per binary, alternating execution order. Every run checked the result
against the independent oracle. Whole-process medians include startup.

| Comparison | Baseline | Updated |
| --- | ---: | ---: |
| Same 0.13 LLVM module built at `-O2`, varying only text runtime code | 21.08 ms | 16.99 ms |
| 0.13 SDK at `db32487` and a 0.14 development build with runtime fault checks, both Release | 21.51 ms | 17.92 ms |

These local comparisons apply to that input and host. Programs using
pipes, terminals or linked C sources use a different input path.

## High-cardinality grouping

[The LINQ benchmark](../benchmarks/linq.py) builds one [integer workload](../benchmarks/linq/Program.csxx)
in Release mode with both compilers. It checks the output of every invocation.
Time includes process startup and shutdown. Use the same Clang, machine and
power settings for both builds. Run with an older executable from revision
`1c59fce` to compare against 0.12.

```sh
cargo build --locked --release
python3 benchmarks/linq.py --baseline /path/to/0.12/csxx --repeats 7
```

The input contains two rows per key. Earlier versions scanned the keys
accumulated so far on each insertion. Hash-based lookup reduces the expected
work to linear time while preserving first-seen order. This workload focuses
on integer keys and does not predict other queries, collision-heavy input or
network throughput.

## Short tasks in 0.15

On all hosts, a task initializes its completion condition only if its
owner actually blocks waiting for it. Already completed tasks and
continuations that suspend on a worker avoid this work. The same rule
applies to [task groups](task-composition.md).

For macOS deployment targets starting at 10.12, the scheduler uses the
system's `os_unfair_lock` and a FIFO queue of waiters per condition.
Each blocked thread borrows one dispatch semaphore. Under the scheduler
lock, the runtime unlinks a timed-out waiter or drains a signal that
arrived while it was reacquiring the lock. Only then can another thread
reuse the semaphore. The number retained depends on peak simultaneous
waits. Shutdown frees them after joining the workers. Windows continues
to use native condition variables. Linux and older macOS targets use
pthreads. The order in which workers run remains unspecified.

The [task benchmark](../benchmarks/tasks.py) runs 4,096 integer jobs
and verifies the checksum and native worker count on each invocation.
On macOS 26.6.2 arm64 with Apple Clang 21.0.0, the 0.14 SDK at
`9418f8e` and a 0.15 preview build produced these whole-process medians.
Both compiled the same program in Release mode at `-O2`. Each comparison
alternated the two binaries after one warm-up per binary and batch size.

| Worker limit | Jobs per batch | Trials per binary | 0.14 | 0.15 |
| --- | ---: | ---: | ---: | ---: |
| Default | 1 | 41 | 23.58 ms | 19.28 ms |
| Default | 8 | 41 | 22.80 ms | 20.40 ms |
| 1 | 1 | 21 | 22.91 ms | 18.83 ms |
| 1 | 8 | 21 | 6.30 ms | 5.92 ms |

```sh
cargo build --locked --release
python3 benchmarks/tasks.py --baseline /path/to/0.14/csxx --repeats 41
CSXX_WORKERS=1 python3 benchmarks/tasks.py --baseline /path/to/0.14/csxx --repeats 21
```

The default runs used one worker for single jobs and eight workers for
batches of eight. With a single worker, several queued calculations can
complete in one wakeup. Very short jobs emphasize coordination overhead.
The results are specific to this host, load and workload. Measure a
representative application before changing the [worker limit](tasks.md#pool-capacity-and-shutdown).
