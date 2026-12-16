# Incremental builds

The [BUILD runner](measure.py) runs a sequence of edits through `csxx check`,
`csxx build --release` and `csxx symbols`. It compares the result of each
command with a clean invocation on exactly the same input paths. It also
runs both executables and checks their output and exit code against the
[fixture oracle](fixtures.py).

Run from the repository root with Python 3.10+, a built 0.25 compiler and
its native toolchain. Linux and macOS also use `nm`. On Windows use `python`
and `target/release/csxx.exe`. Choose a new output file for each run.

```sh
python3 -B benchmarks/incremental-build/test_build.py
python3 -B benchmarks/incremental-build/measure.py --compiler target/release/csxx \
  --smoke --output target/build-smoke.json
python3 -B benchmarks/incremental-build/measure.py --compiler target/release/csxx \
  --output target/build.json
```

Measure the cost of building the Rust compiler separately. For example,
after fetching the locked dependencies, choose an empty Cargo target
directory and run the following in a POSIX shell. Record the toolchain
version, machine and Cargo job count along with the elapsed time.

```sh
time cargo build --locked --offline --release --timings --target-dir target/build-compiler
```

## Edit sequence

Each project has exactly 1, 50 or 500 CSharpX files. In the one-file case
the caller and declarations share a file. In the other projects they live
in separate files. Every additional file provides a method called by the
driver. Its return value contributes to the output. Edits accumulate in
order, change at most one file each and preserve the modification time.
The private and enum edits also preserve file size.

| Revision | Change and expected effect |
| --- | --- |
| `cold` | Empty compiler cache. Checksum starts at 16 plus the sum of the additional methods. |
| `unchanged` | Repeat with the same cache and installed output. |
| `private` | Change a private method body. Add 5. |
| `signature` | Widen a public parameter from `int` to `long`. The same call resolves to a different overload inside the method. Add 5. |
| `generic` | Select the second generic argument instead of the first, keeping the signature. Add 10. |
| `constant` | Change an enum member used in the caller. Add 5. |
| `incompatible` | Add a required parameter. Both check and build must reject the unchanged caller with `CSXX2008`. Still compare source declarations. |
| `restored` | Restore the last good signature and verify the last good result. |

The separate `dependencies` sequence starts with a project reference and a
C import. It repeats unchanged, switches between two libraries with the same
API, edits the referenced implementation, edits the C body, then edits its
included header. Each change preserves size and modification time. The
expected outputs are 15, 15, 25, 35, 41 and 47.

## Validation and timing

- Each round creates a fresh tree. Each command has a distinct
  `CSXX_CACHE_DIR` so running `check` cannot warm the measured build.
  The clean variant sets `CSXX_NO_CACHE=1` and uses empty `bin` and `obj`
  directories. The runner moves the incremental outputs aside and restores
  them between invocations. Neither variant inherits `CSXX_*` settings
  except `CSXX_CLANG`.
- Round zero records stage counts and summed microseconds from
  `CSXX_BUILD_TRACE=1`. The runner checks unchanged frontend hits,
  unchanged-file parse hits after edits, partial method reuse after the
  private edit and, on Linux and macOS, standalone runtime and LLVM object
  hits. The `bodies` stage records `reused` and `total` method counts.
  Inspect `trace.cached.stages.build.link` for the actual link decision
  and time. Windows and projects with C imports always relink. Linux
  dependency reports with ambiguous quoting or spaces can also cause a
  fresh link. Prefer a temporary directory without spaces for Linux runs.
  Stage timings can overlap. Clang driver probes may run alongside runtime
  preprocessing. Runtime and LLVM object compilation can run concurrently.
  The smoke run performs just this pass over eight files and the
  dependency sequence. It has no timing threshold.
- Every pair must match on compiler exit status, stdout, stderr excluding
  trace records, source symbols, emitted LLVM IR and any generated C header.
  Both native programs must print the expected decimal checksum, return it
  modulo 97 and leave stderr empty. On Linux and macOS the runner also
  compares global symbol names and kinds from `nm -gP`, ignoring addresses,
  sizes and order. Windows checks source symbols and LLVM definitions.
  Executable sizes and SHA-256 digests are recorded separately because
  link metadata can vary.
- The full run repeats the sequence for six untraced measured pairs.
  Set `--rounds` to change the count. Each pair reverses the previous
  execution order. Timings include process launch through exit for each
  compiler command. Fixture writes, output handling, execution of the
  generated program and comparisons are outside that interval. The OS
  filesystem cache is uncontrolled. `cold` describes the compiler cache.
- The JSON includes raw nanoseconds, medians in milliseconds, cumulative
  cache file bytes per command and hashes of inputs and checked outputs.
  With six or more pairs, `paired_elapsed_reduction` gives the median of
  `1 - cached / clean` and a 95% bootstrap interval. Positive values mean
  less time. Check individual runs and all edit types, including cold
  overhead, before reporting a speedup.
