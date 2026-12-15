# Request log benchmark

This benchmark compares three native command-line programs on one generated
request log. It exercises standard input, string splitting, integer parsing,
hash tables, allocation, aggregation and formatted output.

See the [macOS arm64 baseline and raw samples](../results/README.md) and the
[separate five-program comparison](../workload-five) with C++ and Go.
Run it from the repository root on macOS or Linux.

```sh
python3 benchmarks/workload.py --rows 100000 --rounds 12 --output results.json
```

The runner builds CSharpX in release mode with Cargo. To select a compiler you
already built, add `--csxx target/release/csxx`. For a quick correctness check,
use `--rows 2048 --warmups 1 --rounds 2`. The default is three warmups and 12
measured rounds on 100,000 rows. Use a multiple of six rounds to balance all
execution orders. The optional `--output` flag writes a JSON report.

## Prerequisites

- Python 3.9 or newer, Rust with edition 2024 support, Clang and `strip`.
- The .NET 10 SDK for the host architecture and the Native AOT build tools.
  The first publish may fetch the host's compiler and runtime packs from
  NuGet. The project has no application package references. MSBuild must be
  able to start and communicate with its task hosts.
- On macOS, the Xcode command line tools, including `codesign`. On Linux,
  install the native linker and development files for libc and zlib.

The Python runner uses only the standard library. Build products and the
generated input live in a temporary directory. Use a quiet machine and keep
the power source, CPU settings and toolchain versions fixed across comparisons.

## Workload and validation

A fixed 64-bit generator produces ASCII records terminated by LF. Each record
contains four tab-separated fields.

```text
/api/cart/03	200	8192	145
```

The fields are route, HTTP status, response size in bytes and latency in
microseconds. There are 128 possible routes and a mix of successes,
redirects, client errors and server errors. The data is synthetic and uses
valid integer fields. Every program receives the same regular file through
standard input and processes it one line at a time.

Each program emits one tab-separated row per route, with the route name,
request count, 4xx count, 5xx count, total bytes, total latency and maximum
latency. Counts and totals use signed 64-bit integers. The Python generator
computes a reference result directly from the generated numbers. After
every process exits, the runner compares the complete output with that
reference, sorting lines to allow different hash table iteration orders.
A mismatch, extra output, nonzero exit code or stderr from a measured
program aborts the run. Warmups undergo the same checks.

## Native builds

CSharpX and .NET compile the same [Program.csxx](Program.csxx). The
[.NET project](Analytics.csproj) includes that file directly. [main.rs](main.rs)
implements the same aggregation in Rust. All three use their standard text
and dictionary APIs. Allocation and buffering differ across these libraries.
For example, Rust splits a line into borrowed fields and copies its route key.
The shared C# source uses `String.Split` and `Dictionary.TryGetValue`.

| Program | Build configuration |
| --- | --- |
| CSharpX | `csxx build --release`, using Clang `-O2` |
| Rust | `rustc --edition=2024 -C opt-level=2` |
| .NET 10 | `dotnet publish -c Release -r <host-rid> --self-contained true -p:PublishAot=true`, speed preference and invariant globalization |

The runner checks for a fresh Native AOT object and compiler response file,
a host-specific .NET 10 ILCompiler pack, and a publish directory containing
only the executable and optional debug symbols. It runs the isolated native
binary directly. The .NET toolchain is needed only for this comparison.

All three executables receive the same host-specific stripping step.
macOS uses `strip -S -x` and ad hoc signing. Linux uses `strip --strip-all`.
The recorded file size counts executable bytes after these steps. It excludes
debug bundles, build directories and system libraries.

## Reading the measurements

- Every sample starts a fresh process. The runner alternates the two modes
  and cycles through all six permutations of the three programs. It opens
  input and output descriptors before timing.
- **Empty launch** passes `--empty` to the same binary. It returns before
  reading input or printing anything. The time includes process creation,
  loader and runtime initialization, argument handling and exit.
- **Workload time** runs from immediately before `os.posix_spawn` through
  `os.wait4` for that PID. It includes startup, reading the warm-cache file,
  aggregation, output and shutdown. Generation, compilation and comparison
  are outside the timed interval. No launch time is subtracted.
- **Throughput** divides the input row count and MiB by each full workload
  time. One MiB is 1,048,576 bytes.
- **Peak RSS** uses each workload process's `ru_maxrss`. macOS reports bytes
  and Linux reports KiB. The runner converts both to bytes and marks a zero
  reading unavailable. RSS includes resident runtime and mapped memory. It is
  platform-dependent and differs from managed heap usage.

The console shows medians and minimum-to-maximum ranges. The JSON file also
records per-process nanoseconds and RSS for both modes, sample order, warmups,
versions, build commands, executable sizes and SHA-256 hashes of the sources,
input and canonical output. Compare results from the same host and dataset.
These measurements describe this CLI workload and its libraries.
