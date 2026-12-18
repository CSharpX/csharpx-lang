# FlushProbe

Run a single native writer on a fresh, isolated file. Use the same
volume and executable for both arms. Keep each run separate from
StoreApi traffic for the standalone comparison. A separate
[same-volume experiment](../writer.md#compare-wal-synchronization-with-another-file)
runs a durable probe alongside a traced writer to check clock overlap.
Both diagnostics are outside application rankings.

A CSharpX compiler containing FileStream.Flush(bool) is required.
From this folder, use PowerShell and choose fresh names for the data and
CSV files. Run the built binary directly to keep compiler messages out
of the report. The Python verifier accepts UTF-8 and UTF-16 with a BOM.

~~~powershell
csxx build . --release
if ($LASTEXITCODE) { throw "Build failed" }
.\bin\Release\FlushProbe.exe durable ".\durable-01.bin" 180 20 > ".\durable-01.csv"
if ($LASTEXITCODE) { throw "Durable probe failed" }
python -B verify.py durable-01.csv --mode durable --seconds 180 --hz 20
if ($LASTEXITCODE) { throw "Invalid durable run" }
.\bin\Release\FlushProbe.exe buffered ".\buffered-01.bin" 180 20 > ".\buffered-01.csv"
if ($LASTEXITCODE) { throw "Buffered probe failed" }
python -B verify.py buffered-01.csv --mode buffered --seconds 180 --hz 20
if ($LASTEXITCODE) { throw "Invalid buffered run" }
~~~

The CLI takes mode, new file path, optional seconds (1–240, default 180)
and optional Hz (10–25, default 20). FileMode.CreateNew prevents overwrites
of the data file. Shell redirection can overwrite its own destination.
The probe retains each data file for inspection. A default run writes
14,745,600 bytes and the maximum is 24,576,000 bytes. The bound applies
to offered slots. Slow synchronous I/O can extend completion time.

## Method

- Before timing, generate distinct 4 KiB pages. Start a 32-bit unsigned
  state at one. Each byte is the top eight bits after multiplying by
  1664525 and adding 1013904223 modulo 2^32.
- Open the file once. Schedule slot i at epoch + floor(i × 10^9 / Hz).
  Sleep in whole milliseconds, rechecking the clock. Late slots catch up
  serially, without resetting the schedule or dropping work.
- Both arms write one page at a time and flush the stream per page.
  Durable adds a synchronous file sync via _commit on Windows or fsync
  on POSIX. Buffered is a diagnostic control only. It must never replace
  a database durability setting.
- Capture all times in memory using the same monotonic nanosecond clock
  as StoreApi. Compare intervals within a single host boot only. No
  per-slot output occurs during measurement. After close, reopen and
  compare every byte, validate event order and print one CSV. Reject
  any nonzero exit. Reopening a file cannot demonstrate power-loss safety.

The CSV repeats the mode, rate and duration, followed by the zero-based
slot and scheduled, issued, post-write and end readings in nanoseconds.
The verifier checks the exact deadlines, ordering, non-overlap, count
and optional expected configuration. Its report includes nearest-rank
P50, P99, P99.9, maxima, first maximum slot and counts over 100 ms for
dispatch (issued minus scheduled), write, flush, service (end minus
issued) and scheduled latency (end minus scheduled). The minimum positive
step and GCD describe observed clock differences. They cannot establish
timer precision. Accept zero-length intervals at coarse resolution.

Use repeated alternating pairs with fresh files. The flush interval also
includes scheduling and stream overhead. This probe has no SQLite locks,
checkpointing, network or HTTP clients. Results alone cannot identify
a driver, device or cause of an individual transaction stall.
