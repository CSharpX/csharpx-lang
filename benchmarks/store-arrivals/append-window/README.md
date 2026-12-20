# Reproduce the 0.30 append-window experiment

Compare the default [StoreApi writer](../../../examples/StoreApi/Notes.csxx)
with one of two private admission rules. The experiment measures whether
waiting briefly to group inserts reduces commit pressure and how much it
costs conditional writes.

The same runner can exercise the [0.33 guarded burst policy](../burst-window/README.md)
with `--burst-window` or [0.34 queue draining](../burst-window/README.md#queue-draining)
with `--drain-ready`. Keep each policy's reports in a separate directory.

* **A** runs the checkout's normal writer.
* **B** ([AppendWindow](AppendWindow.csxx), the default trial) can request
  one 1 ms delay before `BEGIN IMMEDIATE` when the first request is an
  insert and three to five complete requests are available,
  including that insert. It requires a recent multi-command commit and at
  least 12 of the last 16 eligible commits taking 2 ms or longer.
  Conditional changes, a rolled-back first insert, a group of 12 or more
  or a commit taking at least 50 ms reset the history. A failed or late
  timer suppresses the next 64 admission opportunities. A conditional
  change behind an insert can still wait for a timer already requested.
* **C** ([RateWindow](RateWindow.csxx), selected with `--rate-window`)
  measures successful appends over intervals of at least 40 ms. It drops
  samples spanning 100 ms or longer. At 900 appends/s or more, it can request
  one 6 ms delay before `BEGIN IMMEDIATE` when the last group finished less
  than 4 ms ago and fewer than seven complete commands are ready. This
  includes a solitary request. A full group, a failed change or a commit
  taking at least 50 ms clears the estimate. Timer rejection or a wait
  lasting at least 8 ms suppresses the next 64 opportunities.

  The first observed update or delete disables C for the rest of that
  writer's lifetime, even across resets. A peek checks the next ID without
  consuming it. A conditional write farther back in the queue or arriving
  during an outstanding delay can still wait on that first transition.

All three use WAL and require FULL or EXTRA on each connection. The writer
keeps the 16-command cap, savepoints, rollback behavior and acknowledgment
after a successful commit. A timer never owns the write transaction.
Timer resumption can take longer than requested. Fewer commits can still
mean higher scheduled P99.9 or a slower individual WAL sync.

## Run

Use a trusted checkout, Python 3.11+ with SQLite, a working native SDK and
Clang. Keep the toolchain fixed. Start in the repository root and choose
a short, private path on the persistent volume under test. Each invocation
requires a new directory. Allow at least 1 GiB for reports and builds.
Keep the computer awake and avoid other workloads. Record the host,
volume, build revision and compiler checksum with the results.

Choose B or C before collecting either period. Repeat with a fresh path
to test the other policy. Each comparison uses the same baseline A.

```powershell
$cc = (Get-Command csxx.exe).Source
Get-FileHash -Algorithm SHA256 -LiteralPath $cc
$work = Read-Host "New directory under a private test folder"
$trial = 'benchmarks/store-arrivals/append-window'
$policy = @()                 # B
# $policy = @('--rate-window') # Uncomment for C
python -B "$trial/test_stage.py" --compiler $cc
if ($LASTEXITCODE) { throw "Writer correctness check failed" }
python -Bu "$trial/run.py" "$work-smoke" --compiler $cc --smoke @policy
if ($LASTEXITCODE) { throw "Trial setup failed" }
python -Bu "$trial/run.py" $work --compiler $cc @policy
```

The first check tests both policies with one worker under normal and
stress GC. It checks rate and queue boundaries, failed commits, rollback,
reopen and checkpoint behavior. To stage only the application sources, use
`python -B "$trial/stage.py" "$work-source" @policy`. The test checks the
SHA-256 of the staged `examples/StoreApi/Notes.csxx` against these values. Each digest includes the GET handlers in the same file.

| Policy | SHA-256 |
| --- | --- |
| B | `fbe709eb12cdb3019a2a7cbb2e37a0c6e88526010986e3f9a6df3ec83f197e24` |
| C | `e36a90c89bb14d7437100f74c0c4a52c5bc9a1b3d5f0528ed8bc40b72b48d1fe` |

The smoke command runs two short fixed-rate trials and a small eight-client
comparison. It also works on macOS and Linux. Only a full Windows run
evaluates the following budgets.

1. Run the first [fixed-rate period](../paired.md) on fresh databases
   under `data`. Each arm uses the same compiler and SQL tail collection
   settings without the writer probe.
2. Run 12 alternating [CRUD pairs](../../../docs/latency.md) and two
   separate SQL profiles per arm at eight clients, then 32. Each group
   has its own GET and write P99 and P99.9 guards.
3. Repeat both steps with the second fixed order and reverse the client
   count order. Each report is independently replayed before continuing.
4. Exercise the candidate under both GC modes with restart checks and a
   32 MiB WAL limit. Write `soak.json`, then evaluate both mixed comparisons
   and the fixed-rate decision. Check `crud-1.json`, `crud-2.json` and
   `fixed.json`. Each must exist and report `passed: true`. A nonzero exit
   or a missing report requires investigation. Keep the original sample
   files even when the policy fails.

The staged directories are `A` and either `B` or `C`. The fixed protocol
always labels the candidate arm **B** in filenames and reports, including
when the source directory is `C`. Keep the periods from each run together.
For offline replay run the candidate's `benchmarks/store_crud_gate.py`
with `--windows-volume`, `--baseline` pointing to `A` and the eight-client
report first in both periods. This checks that the reports identify a
selected Windows drive and distinct sources without a writer probe.
It cannot authenticate the physical disk. The staged drivers are
independent of later checkout changes. The compiler remains external
and must still match its original hash.

Both policies are experimental. To return to the default, run the original
checkout. Neither the driver nor the staging script edits it. A verified
restart exercises the database under process restart. Hardware power
loss is outside the scope of this test.

## Hosted Windows control

The manual **Windows StoreApi diagnostics** workflow uses the
[diagnostic driver](diagnose.py) in a fresh workspace. To repeat it locally,
run the following from the checkout. Use `--smoke` for a short setup check.

```powershell
python -Bu "$trial/diagnose.py" "$work-hosted" --compiler $cc
```

The first 12-pair comparison builds the default writer twice (AA).
It estimates variation on that runner. Two more 12-pair comparisons
use the default and rate-sensitive writers (AC and AC2). Each includes
both eight and 32 clients. Each invocation independently verifies the raw
reports. A performance miss remains visible in its verdict and the
workflow log. A failed correctness or replay check stops the workflow.

Four separate [instrumented trials](../sync-counts.md) count WAL syncs
at 1,000 writes/s for 30 seconds each in ACCA order. The rate sits above
C's activation threshold. Successful completion does not guarantee
activation. Compare actual counts and the time spent in sync. Keep these
results separate from uninstrumented latency. None of the hosted results
can meet the physical-volume gate, even if all checks pass.
