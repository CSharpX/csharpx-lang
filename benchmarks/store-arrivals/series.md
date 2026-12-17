# Repeat one native StoreApi executable

Use [store_series.py](../store_series.py) for diagnostic comparisons on
one host. A series builds the release application once and starts a fresh
process and database for every trial. Each trial uses the original
[scheduler](README.md), checks every response, drains the service and
verifies SQLite rows, IDs, revisions, sequence and integrity. Tracing of
the slowest SQL calls stays enabled. Extra checkpoint maintenance, client
and writer probes stay off. The writer still commits before publishing
replies and groups at most 16 commands.

Run from the repository root with a release compiler from the same
checkout. On macOS, rebuild after updating the driver so both sides use
[the same monotonic clock](../backend-soak/README.md#same-run-sqlite-timing).
Use Python 3.11 or newer on Windows. Choose a new output directory. The first
command takes at least six minutes. In PowerShell check `$LASTEXITCODE`
after each invocation.

~~~powershell
python -B benchmarks/store_series.py --mode repeat --output target/first
python -B benchmarks/store_series.py --mode repeat --verify target/first
python -B benchmarks/analyze_store_tail.py target/first --output target/first-tail.json
python -B benchmarks/store_series.py --mode repeat --reverse --output target/second
~~~

## Check a prospective data directory

To test the filesystem you intend to use, select an **existing isolated
directory** with the same storage characteristics. Schedule the run away
from production traffic. Each trial uses a fresh private subdirectory.
The driver never opens an existing application database. Keep the verdict
outside the series directory and choose fresh output names.

~~~powershell
python -B benchmarks/store_series.py --mode sustained --database-dir D:\test-data --output target/host-run --verdict target/host-verdict.json
python -B benchmarks/store_series.py --mode sustained --verify target/host-run --verdict target/replayed-verdict.json
~~~

Each of two blocks offers 1,200 writes/s four times followed by 400/s
twice. Each trial lasts 120 seconds, for a total of 24 minutes of offered
traffic plus builds, warmups, drain and verification. A single host run
offers 1,344,000 writes. `--mode sustained-volume` alternates two locations
and takes at least 48 minutes. Use `--alternate-dir PATH` for B and
`--database-dir PATH` for A, omitting the latter to use the default
temporary location for A. In this mode `--reverse` starts with B.

The two sustained modes check every 1,200/s trial against the [single-trial
gate](analysis.md#decisions). The 400/s control requires complete,
fault-free accounting. Missing evidence or a failed budget causes a nonzero
exit. `--allow-drops` is unavailable. Latency checks run after all files
are written so the slowest trials are retained. A failed correctness check
or interrupted measurement can leave only partial evidence. Treat a
missing verdict as unverified. The optional `--verdict` JSON records
counts, reasons, measured ranks, report hashes, queue peaks and recovery
for both placements. Each 1,200/s deadline applies to scheduled arrivals,
including delays before HTTP issue. Run `test_store_recovery.py` on each
location too.

This is a storage check. It cannot certify durability through device loss,
isolate virtual host noise, compare application versions or replace CRUD
and GC stress checks. The Windows [two-minute observations](../../docs/latency.md#two-minute-volume-checks)
illustrate why a pooled tail alone cannot certify a target.

## Design

A uses 32 persistent clients, 64 slots, four workers and the default
temporary directory unless `--database-dir PATH` is supplied. All modes
use one second of backlog at the offered rate. Use the same platform,
compiler, flags, volume and routing library across comparisons. A and B
refer to positions in a schedule. Both run the same executable.

| Mode | Offered rates and duration | Change in B |
| --- | --- | --- |
| `repeat` | 1,200/s for 15 s, then 400/s for 30 s | None, eight trials per rate |
| `volume` | 1,200/s for 15 s | Put only the private SQLite directory under `--alternate-dir PATH` |
| `clients` or `fewer-clients` | 1,200/s for 15 s | Use 64 or 16 clients respectively |
| `workers` or `single-worker` | 1,200/s for 15 s | Use eight or one worker respectively |
| `sweep` | 400, 600, 800, 1,000, 1,100, 1,200, 1,300, 1,500, 2,000/s, each 30 s | A only, ascending then descending |
| `smoke` | 64/s for 1 s twice | None, correctness only |

Each short eight-trial block runs ABBA then BAAB. `--reverse` uses BAAB then
ABBA and reverses the order of rates in `repeat` and `sweep`. Use separate
time periods for independent repetitions. A process is restarted after
each trial. Short trials cannot establish continuous service capacity.

~~~powershell
python -B benchmarks/store_series.py --mode volume --alternate-dir D:\test-data --output target/disks
python -B benchmarks/store_series.py --mode volume --verify target/disks
python -B benchmarks/store_series.py --mode clients --output target/client-count
python -B benchmarks/test_store_recovery.py --compiler target/release/csxx.exe --database-dir D:\test-data
~~~

Use existing data parents. Run the recovery command on each one, including
the default parent by omitting `--database-dir`. It closes a client while
another connection holds the writer lock. It verifies a later failure
and successes on another socket, then reopens the database after process
restart under normal and stress GC with one and four workers. This checks
reply ownership and restart behavior. It cannot simulate a power failure.

## Preserve the evidence

Keep the original directory unchanged. `plan.manifest` identifies the
mode, order, series ID and runner digest. `results.manifest` adds each raw
report's name, start time and SHA-256. Verify with the matching source
revision and options. Replay also recognizes the pinned 7fbcc69 plans
and the 488b989 two-volume experiment with their original driver hashes.
A mixed set of clock implementations or an inverted release and issue
timestamp fails verification. Retain partial files and start a fresh series. Pass `--compiler PATH` to check the original compiler.
Replay checks the sequence, non-overlapping request times, executable
digest, placements, compiler, driver and settings. Directory arguments
on replay check the redacted location. Drive letters can map to the same
device. Record the machine class, volume type, free space, backing device
when known and durability guarantees alongside the run.

Any drop fails by default after all trials. For exploratory overload use
`--allow-drops` during collection and replay to retain an explicit
`incomplete` verdict. Never pool dropped trials. An invalid response,
incorrect persisted row or missing trial fails either way. The short diagnostic modes have no latency threshold.
Use the sustained modes for the [per-trial budgets](analysis.md). Never compare ranks across unrelated hosts as a pair.

## Decision criteria for 0.29.1

1. Require repeated baseline backlog on the target volume. In the slowest
   three seconds compare completed requests, in-flight occupancy, actual
   wait time, full groups, commands already available and time in COMMIT.
   A large client queue cannot establish a seventeenth command at the writer.
2. Test one change at a time. An optional wait cannot explain intervals
   where the writer never waited. Keep the default capacity until at least
   two incidents show consecutive full groups with spare ready commands
   and little optional waiting. Preserve WAL, synchronous mode, timeout,
   savepoints and error handling throughout.
3. Confirm without the probes on a fixed Windows host and persistent
   volume. Alternate stock and candidate across two periods, eight
   120-second runs per arm at 1,200/s and at least four per arm at 400/s.
   Require every 1,200/s candidate to pass `--gate-1200`. List failures,
   worst rounds and pooled ranks separately. Repeat with the change
   removed to check reproducibility.
4. Check zero drops at 400/s and protect pooled P99 and P99.9 at 400/s
   and reads and writes in [paired CRUD](../../docs/latency.md) with
   eight and 32 clients. Investigate any regression over 10% and repeat
   on noisy hosts. Require passing recovery and [paced workload](../backend-soak/README.md)
   checks in both GC modes, first for 120 and then 1,800 seconds. Retain
   the existing memory, handle and WAL limits. These are proposed acceptance
   checks. They do not establish a performance guarantee.
