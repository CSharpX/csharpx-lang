# Backend verification and endurance testing

CSharpX compiles these programs through LLVM and Clang to native executables.
The tests use IPv4 loopback. InventoryApi and StoreApi use SQLite.
OrdersApi uses PostgreSQL and OpenSSL 3. These
checks target the public beta runtime. They do not certify a public deployment.

## What each check establishes

| Check | Required observations |
| --- | --- |
| [InventoryApi](../examples/InventoryApi/README.md) with [its verifier](../tools/verify_inventory_api.py) | Every PUT peer reaches HTTP 100 before any client uploads its body. A duplicate wave commits once. Concurrent orders exhaust 64 units without overselling. Cancelling the same order repeatedly releases four units once. |
| SQLite faults | A failing insert after the stock update rolls the entire transaction back. Killing a process with a committed WAL and starting it again preserves acknowledged writes. Independent SQLite checks require integrity and the original sum of free and reserved units. |
| [StoreApi](../examples/StoreApi/README.md) under [sustained traffic](../benchmarks/backend-soak/README.md) | One winning update per shared revision, exact per-client CRUD results, expected 4xx outcomes, socket rotation, one surviving row after restart and bounded sampled process resources. |
| [Fixed-rate inserts](../benchmarks/store-arrivals/README.md) | Every offer accounted for, independently scheduled deadlines, verified IDs and rows after shutdown, separate queue and HTTP timing, write P99 and P99.9. |
| [OrdersApi controls](service-operations.md) | A locked transaction leaves one worker available for monitoring. Drain preserves the accepted order. Startup, TLS rotation, permissions, rate limiting, log redaction and session cleanup are checked in isolation. |
| [Native task soak](soak.md) | Isolated heaps, file operations, transfers, cancellation, task faults and recovery with ordinary and forced collections. |
| [Scheduled HTTP](listener-capacity.md) | Keep planned, submitted, successful, rejected and late requests separate. Check recovery after load. A configured client limit says nothing about achieved simultaneous connections. |

## Reproduce locally

Run from a checkout with Python 3.10 or newer, Rust and the [native prerequisites](../README.md).
Use `python` and the corresponding `.exe` paths on Windows. Choose a fresh
output path for each measurement.

```sh
cargo build --locked --release
target/release/csxx build examples/InventoryApi --release
python3 -B tools/verify_inventory_api.py examples/InventoryApi/bin/Release/InventoryApi --clients 128
python3 -B tools/verify_inventory_api.py examples/InventoryApi/bin/Release/InventoryApi --clients 128 --normal
python3 -B benchmarks/backend_soak.py --compiler target/release/csxx --seconds 120 --clients 8 --workers 4 --waves-per-second 10 --sqlite-tail --summary --output target/backend-120.json
python3 -B tools/verify_soak.py --compiler target/release/csxx --seconds 120
```

The backend runner starts a new long-lived service for each GC mode.
The eight-client configuration checks 66 replies per wave. Each wave waits
for its predecessors to finish. A slow workload stretches the duration.
Checked throughput includes intentional conflicts, misses and invalid
requests. Also inspect the successful response rate and late wave count.
Latency is measured by the client. Use the scheduled HTTP test for open-loop
capacity. Do not compare timing inside profiling or sanitizer runs.

Pushes to main run 120 seconds per backend GC mode on Linux x64, macOS
arm64 and x64, and Windows x64. Pull requests use ten seconds per mode.
Both retain bounded SQLite intervals for the paced passes and run
a separate GC summary pass and a short full-lifetime
instrumented workload with an 8 KiB aggregate small-object cache budget.
Each job also exercises
the packaged InventoryApi with 64 concurrent uploads and runs its native
client. The backend JSON is attached separately from the SDKs. Select
120 or 1,800 seconds in the CI workflow to extend **each** GC mode in
**both** soak tests. Allow over two hours for the longer selection.
The separate `linux_orders_seconds` input can extend the Linux OrdersApi
pass from eight waves to a one-hour rehearsal on that same SDK.
Allow over three hours when combining both long selections.

## OrdersApi endurance

For the full trial on Ubuntu 24.04 x64, use the same trusted ZIP as the
[other native checks](soak.md#qualify-a-packaged-sdk) in a separate job
with enough time for startup, 86,400 paced waves, shutdown and auditing.
The trial uses the packaged OrdersApi and routing sources. Keep the
progress file, samples, GC summary and final report together.

```sh
python3 -u -B tools/qualify_sdk.py target/candidate/csharpx-sdk-*.zip \
  --out target/native-day --only orders --orders-seconds 86400
```

Follow [the service setup](../examples/OrdersApi/README.md). From a source
checkout, use a new output directory for every run. Use `--bindir PATH`
if the PostgreSQL tools are outside the usual installation directories.

```sh
python3 -Bu benchmarks/orders_soak.py --compiler target/release/csxx --seconds 86400 --out target/orders-day
```

The driver runs one service against its own temporary PostgreSQL cluster.
It uses shared-token mode. Exercise [JWT and service controls](service-operations.md)
separately. Record the commit and executable for each endurance run. A
previous version's ongoing run cannot qualify the new asynchronous driver.
Four persistent HTTPS clients race each reservation and cancellation.
The driver verifies replays, stock totals, rollback, authentication,
body limits and access logs. Each wave has 17 requests. A day targets
1,468,800 checked responses plus three drain and restart responses.
Each wave takes at least one second. Scheduling and slow requests can
extend the run. This measures endurance at a paced load, not capacity.

Inspect `status.json` every ten seconds and `samples.json` every minute
during a day run. Watch service RSS (128 MiB maximum, 24 MiB growth),
handles (growth of 32), database size and backend sessions (at most eight).
RSS excludes the database, client and driver. The summary in `gc.json`
is checked after drain. Success requires `verified: true` after restart,
an independent SQL audit and clean shutdown. A stale heartbeat warrants
investigation. To stop at the next wave, create an empty `STOP` file in
the output directory. Interrupted results do not establish a pass.
CI runs eight waves per platform, separately from the full-day trial.

## Full-lifetime diagnostic pass

For a 30-minute target in each GC mode, run in a fresh output directory.
The two service processes run consecutively by default. Give each invocation
its own status and report paths. Check `verified` and the post-restart
SQLite results before accepting any samples.

```sh
python3 -B benchmarks/backend_soak.py --seconds 1800 --profile-load --process-reuse-bytes 65536 --max-wal-mib 32 --progress target/diagnostic-status.json --deadline-seconds 7200 --output target/diagnostic.json
```

## Memory and diagnostics

- The default process gates are 128 MiB sampled resident memory, 24 MiB
  growth and 32 additional descriptors or handles. The growth check compares
  rolling medians and the final idle sample against the first three steady
  samples. Sampling can miss spikes. Windows handles and Unix descriptors
  are different resources. Adjust thresholds for the workload and host.
- The [GC summary](gc-profile.md) requires a fresh `CSXX_GC_PROFILE` file
  and `CSXX_GC_PROFILE_MODE=summary`. It aggregates every heap using fixed
  histograms and writes totals on normal exit. Use a positive request count
  to drain first. A killed process may leave an incomplete profile.
  `--summary` runs a separate short diagnostic workload. To account for
  every heap across the long run, use `--profile-load` separately. It
  stores observations under `diagnostic_load` and excludes timing gates.
- `--progress` publishes a replaceable snapshot at a fresh path even before
  exit. Check its state, sample time, wave count, RSS, handle count, database
  size and WAL size. `--max-wal-mib 32` rejects observations over 32 MiB.
  This samples file size, so it cannot enforce a hard disk quota.
  `--deadline-seconds` terminates a stalled native process.
- `CSXX_GC_PROCESS_REUSE_BYTES` sets one budget across the main and worker
  small-object caches. In a full profile, compare the combined peak to the
  limit and check for zero outstanding reservations after shutdown.
- Keep the default task reuse limit of zero until a workload benefits.
  `CSXX_GC_REUSE_BYTES=0` disables small-object caching on the main heap.
  `CSXX_GC_TRIM_ON_WAIT=1` releases that cache before waiting for pending
  tasks. These controls do not limit live objects, the separate byte pool,
  stacks, sockets, SQLite pages, the filesystem cache or total RSS.
- Set [transport limits](http-server.md#buffer-budgets) before starting a
  listener. [Request traces](listener-profile.md) report additional native
  buffers. Inline storage and shared reactor scratch space also cost memory.

## Rehearse an SDK rollback

CI checks the pinned public 0.37 SDK and VSIX against both packaged
compilers as described in the [migration guide](stability.md).
Main-branch CI also retains the archived 0.29.1 rollback check.
The test uses isolated databases and runs both binaries on the same host.

Use two trusted, extracted SDKs for the current host with executable
compilers, Clang, OpenSSL 3 and PostgreSQL server tools. Pass the previous
SDK root first, then the candidate. Each must contain `bin` and `examples`.
Set `PGBIN` or append `--bindir PATH` if PostgreSQL needs an explicit path.

```sh
python3 -B tools/verify_backend_rollback.py /path/to/sdk-0.29.1 /path/to/sdk-0.30
```

The [verifier](../tools/verify_backend_rollback.py) prints compiler versions
and hashes and builds each SDK's own examples in a separate temporary tree.
It kills the candidate StoreApi after an acknowledged update, then checks
WAL recovery, stale revision rejection and integrity using the previous
build. OrdersApi drains normally between versions. A cancellation replay
must restore stock exactly once. Both tests use disposable databases on
the same host. They cover the example schemas only.

## Incident and rollback checklist

1. Stop sending traffic on any unexpected response, duplicate debit,
   integrity failure, stuck shutdown, sanitizer report or resource breach.
   Save the exact SDK checksum, options, report and exit status. Keep test
   data separate from live databases.
2. Reproduce with one worker, then multiple workers. Compare ordinary GC
   with stress and both reuse limits at zero. Check listener credits, file
   handles, SQLite lock times and worker saturation before attributing RSS
   growth to the collector.
3. Stop writers. Use SQLite backup facilities for a consistent snapshot.
   A database file copied without its live WAL can omit committed changes.
   Check integrity and stock totals on a copy. Preserve the failed files.
4. Restore the last verified executable and compatible database snapshot
   together. A compiler downgrade alone does not roll back stored data.
   Recheck health, a known key, replay and cancellation on a disposable
   copy before resuming work. Reconcile writes since the backup separately.

## Open release risks

InventoryApi uses a one-slot channel for write admission. StoreApi has
[separate reader and writer queues](latency.md) and groups up to 16 writes.
Waiting handlers suspend, while active SQLite calls occupy workers. SQLite
allows a single writer. Another process can still cause a busy timeout. The SQLite
examples have no authentication or TLS. None of these examples provides
automatic failover, quota, key expiry or live migration. A process kill exercises WAL recovery, not power loss
or disk failure. A short CI run cannot establish day-scale stability,
capacity on a production network or ABI compatibility. Follow the
[beta gates](roadmap.md) for those decisions.
