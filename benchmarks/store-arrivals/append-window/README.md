# Reproduce the 0.30 append-window experiment

Compare the default [StoreApi writer](../../../examples/StoreApi/Notes.csxx)
with a [private admission rule](AppendWindow.csxx). The experiment asks
whether concentrating short waits on bursts of inserts reduces commit
pressure without delaying conditional writes.

* **A** runs the checkout's normal writer.
* **B** can request one 1 ms delay before `BEGIN IMMEDIATE` when the first
  request is an insert and three to five complete requests are available,
  including that insert. It requires a recent multi-command commit and at
  least 12 of the last 16 eligible commits taking 2 ms or longer.
  Conditional changes, a rolled-back first insert, a group of 12 or more
  or a commit taking at least 50 ms reset the history. A failed or late
  timer suppresses the next 64 admission opportunities. A conditional
  change behind an insert can still wait for a timer already requested.

Both use WAL and require FULL or EXTRA on each connection. The writer
keeps the 16-command cap, savepoints, rollback behavior and acknowledgment
after a successful commit. A timer never owns the write transaction.
Reducing the number of commits need not reduce the worst sync time.

## Run

Use a trusted checkout, Python 3.11+ with SQLite, a working native SDK and
Clang. Keep the toolchain fixed. Start in the repository root and choose
a short, private path on the persistent volume under test. Each invocation
requires a new directory. Allow at least 1 GiB for reports and builds.
Keep the computer awake and avoid other workloads. Record the host,
volume, build revision and compiler checksum with the results.

```powershell
$cc = (Get-Command csxx.exe).Source
Get-FileHash -Algorithm SHA256 -LiteralPath $cc
$work = Read-Host "New directory under a private test folder"
$trial = 'benchmarks/store-arrivals/append-window'
python -B "$trial/test_stage.py" --compiler $cc
if ($LASTEXITCODE) { throw "Writer correctness check failed" }
python -Bu "$trial/run.py" "$work-smoke" --compiler $cc --smoke
if ($LASTEXITCODE) { throw "Trial setup failed" }
python -Bu "$trial/run.py" $work --compiler $cc
```

The first check runs the native writer failure and reopen tests with one
worker under normal and stress GC. The smoke command runs two short fixed
trials and a small eight-client comparison. It also works on macOS and
Linux. Only a full Windows run evaluates the following budgets.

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

Use the staged `A` and `B` source trees for offline replay. For example,
run `B/benchmarks/store_crud_gate.py` with `--baseline` pointing to `A`
and pass the eight-client report first in both periods. The staged
drivers are independent of later checkout changes. The compiler remains
external and must still match its original hash.

The policy is experimental. To return to the default, run the original
checkout. Neither the driver nor the staging script edits it. A verified
restart exercises the database under process restart. Hardware power
loss is outside the scope of this test.
