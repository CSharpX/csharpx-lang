# Test writer policies on a persistent Windows volume

Policy D is [StoreApi's opt-in `--burst-wait` mode](../../../examples/StoreApi/README.md#experimental-insert-bursts).
It adds one possible 1 ms wait before opening a transaction when both the
recent insert rate and commit costs are high. Earlier [append-window trials](../../../docs/windows-store-030.md)
missed at least one queue or tail budget. Fewer commits alone do not
qualify D for default use.

Policy E is [StoreApi's opt-in `--drain-ready` mode](../../../examples/StoreApi/README.md#experimental-queue-draining).
It narrows the regular 2 ms wait and reduces queue checks while draining
already published commands. Use the same controls and gates for both
experiments.

## Reproduce the comparison

Use Python 3.11 or later, a native release compiler, Clang and an isolated
test directory on the target persistent volume. Use the same compiler
for both arms and retain its SHA-256. Run one comparison at a time.
Each command that creates a trial requires a fresh destination.

```powershell
$cc = (Get-Command csxx.exe).Source
Get-FileHash -Algorithm SHA256 -LiteralPath $cc
$work = Read-Host "New directory under a private test folder"
$trial = 'benchmarks/store-arrivals'
python -B "$trial/burst-window/test_stage.py" --compiler $cc
if ($LASTEXITCODE) { throw "Burst fixture failed" }
python -Bu "$trial/append-window/run.py" "$work-smoke" --compiler $cc --burst-window --smoke
if ($LASTEXITCODE) { throw "Smoke failed" }
python -Bu "$trial/append-window/run.py" $work --compiler $cc --burst-window
```

The [staging script](stage.py) freezes the application, router and drivers
in `A` and `B`. A runs the default. B denotes **policy D** in this
comparison. Its only source change enables the flag when no fifth
argument is supplied. Both use the same writer, WAL, FULL or EXTRA on
each open, automatic checkpoints, per-command savepoints, a 16-command
cap and replies after COMMIT. Use the original app to restore the default.

### Queue draining

To compare the default against **policy E**, use the setup above and
fresh directories. The candidate always occupies arm `B`. Never combine
reports from different policies.

```powershell
$drain = Read-Host "New directory for E under a private test folder"
python -Bu "$trial/append-window/run.py" "$drain-smoke" --compiler $cc --drain-ready --smoke
if ($LASTEXITCODE) { throw "Smoke failed" }
python -Bu "$trial/append-window/run.py" $drain --compiler $cc --drain-ready
```

To freeze just the sources for diagnostic runs use
`python -B "$trial/burst-window/stage.py" $drain --drain-ready` with a
new destination. Run the probe below with `$work = $drain`. For E,
`ordinary_attempts` counts the retained 2 ms requests. Both arms must
have zero `burst_attempts`. The probe records actual attempts only.

### Correctness and acceptance

The [native fixture](test_stage.py) seeds synthetic history in a disposable
build. It tests the 900/s boundary, just below and at 2 ms, incomplete
triples, conditional writes, timer acceptance and rejection with one worker,
failure recovery and reopened database contents under both GC modes.
For E it checks the number of complete commands available across prefix
and capacity boundaries, preloads one to 33 commands, tests a conditional
miss in either of the first two positions, and observes the actual timer
and 15-command prefix branches. It repeats savepoint, lost transaction,
deferred COMMIT failure and FIFO visibility checks with E enabled.
The timed applications contain no seeded history or test assertions.

The smoke run only checks the drivers. The full [paired protocol](../paired.md)
requires two periods and evaluates each high-rate trial, the pooled 400/s
guard and queue recovery. Inspect `fixed.json`, both `crud-*.json`
verdicts and `soak.json`. Keep every failure. Neither partial coverage
nor a passing smoke run qualifies a policy. Account for [the lower bound
from a single slow WAL sync](../wal-queue.md). A pre-transaction timer
cannot shorten a sync already blocking the writer.

## Observe actual activation

Use a separate [instrumented trial](probe.py) after stopping other traffic.
It extends [the sync count probe](../sync-counts.md) in a disposable build.
It writes the wait trace at shutdown. To stage only the sources, use
`python -B "$trial/burst-window/stage.py" $work` instead of collecting
the full comparison. Run the following on that staged pair or on the
completed comparison. Choose fresh report paths on every invocation.

```powershell
$probe = "$work/A/benchmarks/store-arrivals/burst-window/probe.py"
foreach ($id in 'A1','B1','B2','A2') {
    $arm = $id.Substring(0,1)
    $options = @('--project', "$work/$arm/examples/StoreApi", '--compiler', $cc,
                 '--database-dir', "$work/data", '--rate', 1200, '--seconds', 30)
    python -B $probe @options --output "$work/trace-$id.json"
    if ($LASTEXITCODE) { throw "Capture failed" }
    python -B $probe @options --verify "$work/trace-$id.json"
    if ($LASTEXITCODE) { throw "Replay failed" }
}
```

`admission.events` records the one-based batch ID, signed delay request
in milliseconds, and two timestamps relative to the arrival epoch in
nanoseconds. Each interval starts at the admission decision and ends
after recording the timer outcome. A negative sign indicates rejection.
`ordinary_attempts` counts 2 ms requests. `burst_attempts` counts 1 ms
requests. `rejected` covers both. Zero burst attempts in B means this
capture provides no evidence of the extra timer's effect.

Replay checks group order and sizes, rejects attempts in warmup or outside
the corresponding request and checks the trace against the VFS capture.
Use this script for replay. The original sync-count tool expects reports
without the extra admission fields. Keep all diagnostic timings out of
the fixed and mixed latency gates. These observations cannot establish
physical power-loss behavior.
