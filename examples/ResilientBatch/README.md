# ResilientBatch

Sum signed 32-bit readings in batches of up to eight. Invalid values get
a diagnostic in input order. Valid values still contribute to the 64-bit
total. Run from the repository or extracted SDK root.

```sh
csxx run examples/ResilientBatch --release
```

With no arguments, the program uses four sample readings.

```text
Row 2: invalid integer
Row 3: out of range
Accepted 2, rejected 2, total 42
```

Pass one argument per reading to replace the sample. This command limits
the scheduler to one unfinished job on a POSIX shell.

```sh
CSXX_MAX_JOBS=1 csxx run examples/ResilientBatch --release -- 1 2 3 4 5 6 bad 8 9 10 11
```

The program reports 10 accepted readings, one rejection at row 7 and a
total of 59. On PowerShell, set `$env:CSXX_MAX_JOBS = "1"` before running
`csxx` and clear it with `Remove-Item Env:CSXX_MAX_JOBS` afterwards.

A submission can fail before a task exists. The caller handles
`InvalidOperationException` by parsing that reading locally. It observes
every admitted task once and catches both local and worker parse errors.
The program exits with status 1 if all rows fail. This small workload
illustrates recovery. For a hot loop processing untrusted integers, use
`int.TryParse` to avoid allocating exceptions for expected bad input.

See [runtime faults](../../docs/runtime-faults.md) and
[pool capacity](../../docs/tasks.md#pool-capacity-and-shutdown).
