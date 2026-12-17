# Reproduce the StoreApi writer wait experiment

[trial.py](trial.py) is the frozen harness from the [Windows measurements](../../../docs/windows-store-0291.md).
Keep it byte-for-byte intact, including its original docstring. Run the
staged copy. Both arms use the same native SDK, routing library, benchmark
drivers and database volume.

- A (`control`) uses the checkout's default writer. Waiting becomes eligible
  after at least 12 of 16 changed commits take 3 ms or longer.
- B (`src`) changes only the final argument of `Notes.ProcessAsync` from
  `steadyWait` to `true`. This enables the [experimental wait rule](../../../examples/StoreApi/README.md#experimental-wait-policy)
  without changing the drivers. Entry requires 16 consecutive slow changed
  commits. Both arms disable waiting below 12. Neither uses passive maintenance.

Both require WAL and at least FULL synchronization, commit at most 16 commands
and reply after commit. The [historical probes](../analysis.md#reproduce-the-windows-probes)
at `1f771df` used the system synchronization setting. A already includes
explicit checks. This experiment isolates the wait rule. It cannot measure
the cost of those checks or establish a speedup over the historical binary.

## Prepare a fresh workspace

Use a trusted checkout, Python 3.11+ with sqlite3, a trusted unpacked Windows
x64 SDK containing `bin/csxx.exe`, and Clang 15+ with a working linker and
system headers. Select Clang via PATH or set `$env:CSXX_CLANG` to its absolute
path. Use an existing private parent directory on the persistent volume under
test. Keep it outside the SDK and away from production databases. Use a short
path and leave space for raw reports and builds.

Run in PowerShell from the repository root. Staging copies only the compiler,
the frozen harness and the selected source files. It downloads nothing and
refuses to overwrite an existing workspace.

~~~powershell
$sdk = Read-Host "Absolute path to unpacked SDK"
$volume = Read-Host "Absolute path to isolated test directory"
$work = Join-Path $volume 'wait-run-1'
python -B benchmarks/store-arrivals/wait-policy/stage.py --sdk "$sdk" --output "$work"
if ($LASTEXITCODE -ne 0) { throw "Staging failed" }
$cc = Join-Path $work 'sdk\bin\csxx.exe'
Get-FileHash -Algorithm SHA256 -LiteralPath $cc
& $cc doctor
if ($LASTEXITCODE -ne 0) { throw "Check the toolchain" }
~~~

The original control input digest printed by staging was
`45620538d5618a2d960b378ae85fb8111b1a0879a66feb071729a59fa45acabc`.
Compare the compiler hash with the [evidence identifiers](../../../docs/windows-store-0291.md#evidence-identifiers).
Record any differences as a new configuration. The stage helper checks the
frozen harness hash and rejects missing or ambiguous writer call sites.

## Run and replay

Use the same PowerShell session. Run one experiment at a time. The smoke
check offers 64 writes/s for one second per arm. The recovery check exercises
both policies with normal and stress GC. Databases use fresh subdirectories
under `data`. These checks do not simulate hardware power loss.

~~~powershell
$trial = Join-Path $work 'trial.py'
python -Bu "$trial" smoke
if ($LASTEXITCODE -ne 0) { throw "Smoke check failed" }
foreach ($arm in 'control','src') {
    python -Bu "$work\$arm\benchmarks\test_store_recovery.py" --compiler "$cc" --database-dir "$work\data"
    if ($LASTEXITCODE -ne 0) { throw "Recovery failed for $arm" }
}
foreach ($mode in 'mixed','fixed') {
    python -Bu "$trial" $mode
    if ($LASTEXITCODE -notin 0,1) { throw "Collection failed for $mode" }
    python -Bu "$trial" $mode --verify
    Write-Host "$mode replay exit $LASTEXITCODE"
    if ($LASTEXITCODE -notin 0,1) { throw "Replay failed for $mode" }
}
~~~

Repeat in a separate time window with fresh output directories. Replay
infers the order from the manifest. Omit `--reverse` during replay.

~~~powershell
foreach ($mode in 'mixed','fixed') {
    $out = Join-Path $work "results\$mode-reverse"
    python -Bu "$trial" $mode --reverse --output "$out"
    if ($LASTEXITCODE -notin 0,1) { throw "Collection failed for $mode" }
    python -Bu "$trial" $mode --verify --output "$out"
    Write-Host "$mode reversed replay exit $LASTEXITCODE"
    if ($LASTEXITCODE -notin 0,1) { throw "Replay failed for $mode" }
}
~~~

## Read the verdicts

- `mixed` runs 12 alternating pairs and two profile pairs at each of 8 and 32
  clients. The [CRUD guard](../../store_crud_gate.py) allows at most 10%
  regression in each pooled GET and write P99 and P99.9. Reversal changes
  client-count order only. This closed-loop test slows arrivals under load.
- `fixed` schedules 2,688,000 writes over 48 minutes plus overhead. Each arm
  runs eight 120-second trials at 1,200/s and four at 400/s. The order is
  ABBA+BAAB, ABBA, BAAB+ABBA, BAAB at alternating high and low rates.
  Reversal swaps A and B in the schedule. Each high-rate trial must meet
  the [single-trial budget](../analysis.md#decisions). Both arms must pass
  with no drops. At 400/s, B's pooled scheduled P99 and P99.9 may each rise
  by at most 10%. Inspect `arm_passed`, `controls_400` and individual failures
  even if the pooled high-rate tails improve.

For `trial.py`, exit 0 means pass, 1 means a recorded gate failure, and
2 means a usage, execution or verification error. Treat missing verdicts
and partial runs as unverified. Keep the workspace intact for replay. Each
`results/<mode>` contains progress, driver logs, manifests, raw reports and
`verdict.json`. Identify fixed trials by their `arm` and `file` fields as
per-arm filenames reuse the single-series naming scheme. Replay checks
recorded evidence and cannot authenticate physical storage or host load.
