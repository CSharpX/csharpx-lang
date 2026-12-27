# Native task soak test

The [runner](../tools/verify_soak.py) builds the [fixture](../tests/native/soak.csxx)
in Release mode once. It keeps a single child alive throughout each mode so
heap growth, task leaks and missed wakeups can accumulate across iterations.
It requires the CSharpX compiler, Clang and Python 3.9 or newer. No network
service or .NET installation is required.

For a separate test with persistent HTTP clients, conflicting edits, SQLite
restarts and descriptor budgets, see [backend stability](backend-stability.md).

## Run in CI

Pull requests run ten seconds per mode. Pushes to main use 120 seconds.
Each job runs the native SDK ZIP on its matching host. The matrix covers
Ubuntu 24.04 x64, Windows x64 and both
[macOS runner architectures](https://docs.github.com/en/actions/reference/runners/github-hosted-runners).
An unsuccessful check fails the native job and blocks the
release gate. For a longer trial, choose **Run workflow** in the CI
workflow and select 120 or 1,800 seconds per mode. Inspect the worker
counts, round counts, collection totals and RSS summaries in each host log.

## Qualify a packaged SDK

From the matching checkout, pass a single trusted SDK ZIP to
[qualify_sdk.py](../tools/qualify_sdk.py). The full suite uses Clang,
OpenSSL 3 and PostgreSQL server tools. Use a new report directory for
every run. Set `PGBIN` when necessary. The command uses temporary install,
cache and database directories and communicates over IPv4 loopback.

```sh
python3 -u -B tools/qualify_sdk.py target/candidate/csharpx-sdk-*.zip \
  --out target/native --seconds 1800 --orders-seconds 8
```

The host check compares the archive name, executable header and compiler
version. The report records the SDK and compiler digests, checkout, tool
versions, commands and hashes of each completed check. A failed attempt
keeps the reports already written. Preserve these alongside the job log.
The driver can also run one suite with `--only tasks`, `--only http`,
`--only backend` or `--only orders`. Use the same archive for each part.
Separate resource tests from throughput measurements.

The [HTTP fixture](../tests/native/large_http.csxx) compares the bytes in
a 20 MiB chunked download, an 18 MiB plus 321 byte file, a 12 MiB plus
19 byte binary echo and a 10 MiB plus 7 byte chunked upload in both GC
modes. CapacityApi exercises 16 partial uploads that disconnect after
HTTP 100 and checks admission, rejection, recovery and shutdown at
1, 2, 4, 8 and 16 slots. StoreApi checks the SQLite WAL, recovery and SQL
contents. The short OrdersApi run checks the harness. The separate
[24-hour run](backend-stability.md#ordersapi-endurance) remains required
on Ubuntu x64. A passing short run cannot qualify a longer duration.

## Run locally

From a checkout on macOS, Linux or Windows, build the compiler and run a
short check. The default compiler is `target/debug/csxx` or `csxx.exe`
in that directory on Windows.

```sh
cargo build --locked
python3 tools/verify_soak.py --seconds 5
```

On Windows, use `python` if that is the name of your Python interpreter.
To test an installed SDK, supply the path to its executable with
`--compiler`. Use the following example for a total of one hour of
workload time, plus compilation and shutdown.

```sh
python3 tools/verify_soak.py --compiler target/debug/csxx --seconds 1800
```

`--seconds` applies **to each mode**. The first process runs with ordinary
GC and one compute worker. Both use a single file worker. The second uses four compute workers and
`CSXX_GC_STRESS=1`. Override the worker counts with `--normal-workers`
and `--stress-workers` in the range 1 through 128. These settings replace
any inherited worker and GC settings. Queue limits are reset to the
[runtime defaults](tasks.md#pool-capacity-and-shutdown).
For a day-long trial with these
two processes, choose `--seconds 43200`. A day-long trial requires a
host that stays awake.

## What each window checks

1. The driver writes one seed and waits for a response. The program starts
   four rounds in sequence. Each round queues 16 workers, a cancellable
   delay and an unobserved worker whose handle is dropped before completion.
2. The workers parse JSON and retain deferred LINQ queries across a timer
   suspension. They compute a sum, update separate slots of a shared array,
   add to one atomic total, enqueue their IDs in a shared
   [`ConcurrentQueue<int>`](concurrent-queue.md) and a 16-slot
   [`BlockingCollection<int>`](bounded-queue.md), and read and write a shared string.
   Each worker also asynchronously sends its ID over a [channel](channels.md)
   with zero, one or two slots. The receiver checks for missing or duplicate
   IDs. A final empty read must observe cancellation before channel completion.
3. After publishing updates, one worker accesses an invalid array index,
   one divides by zero and two explicitly throw. The round registers overlapping `WhenAll` and `WhenAny` groups, checks that
   the winner has completed, observes the failed group and checks that
   every input has finished. The full bounded queue must reject one extra
   item. The round then closes admission. Four consumers drain both queues.
   Atomic counts must show each producer ID exactly once per queue, including
   IDs from failed jobs. The bounded queue must transition to completed
   only after draining. The round also awaits every
   job twice in reverse order and checks the results, typed runtime faults
   and explicit exception messages both times. It cancels the outstanding timers,
   observes the cancellation twice and checks the `finally` counters,
   including cleanup by the worker whose handle was dropped.
4. Once per window, the child writes its seed and checksum with
   `WriteAllLinesAsync`, then observes one `ReadAllLinesAsync` handle twice
   in a group. It checks the identity and contents of the result arrays.
   It also writes and reads a six-byte record containing the seed, checksum,
   a zero byte and high-bit bytes with `WriteAllBytesAsync` and
   `ReadAllBytesAsync`. A second read with `File.OpenRead` copies the file
   to a growing `MemoryStream` in two-byte chunks. Both reads must match
   the original record. A third stream writes, flushes and reads the same
   bytes asynchronously. The `await using` scopes dispose all streams
   before the child replies. All I/O happens in the temporary directory.
5. The driver checks the returned seed and checksum against an independent
   Python calculation. It cycles through 31 seeds and reports progress every
   30 seconds. Throughput varies with timer resolution and host load.

## Failure criteria

- A wrong response, an unexpected exit, trailing output or an unexpected
  diagnostic fails the run. The main heap must report collections and
  reclaimed bytes at exit. These counters exclude private worker peaks.
- The default deadline for a window or final shutdown is 20 seconds.
  `--timeout` changes this deadline. A blocked child is terminated so the
  test cannot wait indefinitely on a native task.
- The driver samples the child process at window boundaries while it waits
  for the next seed. It reads Linux `VmRSS`, macOS `ps` RSS or the Windows
  working set. The driver must be able to inspect its own child. Samples
  are spaced by at least one second for runs of eight seconds or longer,
  or one eighth of the requested duration for shorter runs.
- Each sample must stay at or below `--max-rss-mib`, default 256 MiB.
  The first three samples establish a median baseline. A rolling median
  of three samples exceeding that baseline by more than
  `--max-growth-mib`, default 32 MiB, fails the run. The summary reports
  the maximum observed sample and maximum positive median increase.

The limits are test budgets for this fixture. Sampling can miss transient
spikes and small leaks. A short pass exercises the harness and the workload.
Record the compiler revision, host, duration, worker counts and summaries
for longer trials. Keep [native sanitizer checks](tasks.md#regression-checks)
and application-specific load tests in the validation plan.
