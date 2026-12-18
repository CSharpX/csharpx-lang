# Grouping writes on a busy volume

This experiment changes the optional wait rule in a private copy of
StoreApi. The shipping writer stays unchanged. Use a fresh destination.

```powershell
python -B benchmarks/store-arrivals/wal-window/test_probe.py --compiler target/release/csxx.exe
python -B benchmarks/store-arrivals/wal-window/probe.py target/warm
```

Repeat with `--warm-delay-ms 1` and a separate destination to test a
shorter wait in the new band. Reverse the order to B1, A1, A2, B2 and
then A3, B3, B4, A4. The original slow path keeps its 2 ms wait in both
variants. Do not combine control trials from different series.

A is the checkout. B adds a rolling 16-commit window for changed commits
taking at least 2 ms. When the existing 3 ms rule would stay off, B can
request a 2 ms wait (1 ms in the shorter experiment) if at least 12 samples
meet the new threshold, the last batch contained more than one command, less than 50 ms has elapsed,
and three to five complete commands are ready including the current one.
The capacity, saturation and timer cooldown checks still apply. A wait
never holds a write transaction. Both writers require WAL and at least
FULL synchronization, cap groups at 16 and only acknowledge a successful
commit. A failed transaction is never retried.

Run from the repository root with an isolated existing database directory,
the same SDK, and fresh report names. Keep independent probes stopped.

```powershell
$compiler = "target/release/csxx.exe"
foreach ($id in "A1","B1","B2","A2","B3","A3","A4","B4") {
    $app = if ($id.StartsWith("A")) { "examples/StoreApi" } else { "target/warm/examples/StoreApi" }
    $rate = if ([int]$id.Substring(1) -le 2) { 1200 } else { 400 }
    $seconds = if ($rate -eq 1200) { 120 } else { 30 }
    $file = "target/warm/$id.json"
    python -B benchmarks/store_arrivals.py --compiler $compiler --database-dir D:\isolated --project $app --clients 32 --workers 4 --slots 64 --sqlite-tail --seconds $seconds --rate $rate --backlog $rate --output $file
    if ($LASTEXITCODE) { throw "Trial failed" }
    python -B benchmarks/store_arrivals.py --compiler $compiler --project $app --verify $file
    if ($LASTEXITCODE) { throw "Replay failed" }
}
python -B benchmarks/analyze_store_tail.py target/warm
```

Each database must pass acknowledgement, content, sequence and integrity
checks. Subtract 32 serial warmup commits from the SQL commit count.
A lower number of transactions does not establish a reduction in sync
latency. Compare the scheduled P99 and P99.9, the full queue timeline
and the [mixed CRUD guard](../../../docs/latency.md) before changing
defaults. The native test covers the threshold, saturated and idle exits,
rollback, reopening a failed connection, and ordered replies.
