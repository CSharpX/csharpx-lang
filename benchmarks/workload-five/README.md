# Five native implementations of the request log

Use this runner to compare five implementations on one host. It shares the frozen v1 generator, reference output, three original builds, validation and timing with the [three-program runner](../workload). The [compiler A/B experiment](../../docs/log-performance.md) isolates a CSharpX optimization separately.

## Reproduce

Use macOS or Linux with Python 3.10+, an installed native CSharpX SDK, the [original build prerequisites](../workload/README.md#prerequisites), Clang with C++20 headers, Go 1.18+ and `file`. Dependency inspection uses `otool` on macOS or `readelf` on Linux. Rust, Go and the .NET 10 SDK build the comparison programs. They are optional for CSharpX developers.

From the repository root, use new output paths for each run. Supply `--csxx /path/to/csxx` if the compiler is outside PATH.

```sh
python3 benchmarks/test_log_five.py
python3 benchmarks/log_five.py --seed 13048069 --output stream-1.json
python3 benchmarks/log_five.py --cpp-reader posix --seed 13048069 --output posix-1.json
python3 benchmarks/log_five.py --cpp-reader posix --seed 271828 --output posix-2.json
python3 benchmarks/log_five.py --seed 271828 --output stream-2.json
```

The default is 100,000 rows. Use `--rows 2048 --groups 1` for a smoke test or `--rows 1000000` for the longer fixture. All three fixtures have pinned input and normalized output hashes. Build or validation failures return a nonzero exit code and retain a failed report with no performance summary. Inspect failed reports for local paths before sharing them.

## Compared programs

- CSharpX compiles the [original program](../workload/Program.csxx) with `csxx build --release` and Clang at `-O2`. The installed compiler uses its default string splitting strategy.
- .NET 10 Native AOT uses the same source, the host RID and the original speed-optimized publish settings. The runner checks the native object, compiler response file, ILCompiler version and standalone publish output.
- [Rust](../workload/main.rs) uses `rustc --edition=2024 -C opt-level=2`.
- [C++20](main.cpp) uses `clang++ -std=c++20 -O2` with `std::getline`, `std::from_chars` and `std::unordered_map`. The optional `--cpp-reader posix` selects POSIX `getline`. It keeps the numeric parser, map and output unchanged.
- [Go](main.go) uses `go build`, `bufio.Scanner` with its default token limit, `strings.Cut`, `strconv.ParseInt` and a map. The driver clears runtime tuning overrides and queries the executable for the default `GOMAXPROCS` outside timing.

Each program processes the same regular file on stdin in a single application loop. Comparison covers valid generated input. Malformed input handling and long-line limits differ. Each program emits all six aggregates for every route. Every launch, including warmup, must exit successfully with empty stderr and match all expected output bytes after row sorting. Each program also supports an empty launch that returns before reading.

## Method

Three warmup rounds precede three groups of ten timed rounds. For each group the seed determines a permutation. Each cyclic rotation is paired with its reverse. Each program occupies each position twice per group. Empty and full runs alternate their starting order. The report retains every position, duration, user and system CPU time, per-process peak RSS, compiler command, command duration and executable hash. It also lists linked libraries and stripped binary bytes. Codesigning on macOS uses the local ad hoc identity.

The monotonic clock covers process spawn through exit, with warm file cache. Output verification runs afterward. Build command durations include any tool caches, package restore and startup. They are diagnostic samples. The runner does not control frequency, cache eviction, background tasks, runtime helper threads or persistent processes. Executable size excludes system libraries and installed toolchains. Compare results only inside the same host and run.

See the [0.19 measurements and raw samples](../results/README.md#five-program-comparison-with-the-019-preview).
