# CSharpX benchmarks

For other workloads see the [native performance guide](../docs/performance.md),
[request log comparison](workload/README.md) and
[log optimization experiments](../docs/log-performance.md).

## Native request log comparison

[Compare serial and parallel readers in 0.32](workload-vector/README.md).
For the earlier experiment,
[compare CSharpX with optimized Rust](workload-span/README.md) on the same
input. The experiment isolates array and span indexing from managed
allocation counts and checks each process against the reference result.

## Sustained HTTP and SQLite

[Run the backend workload](backend-soak/README.md) to verify concurrent
writes, recovery, GC accounting and process resources. Compare two StoreApi
source trees with the [paired CRUD runner](store_compare.py) and the
[measurement guide](../docs/performance.md#sqlite-writer-reuse-in-026).
Schedule a separate
[listener test](../docs/listener-capacity.md) for offered-rate latency.

## Incremental compilation

The [BUILD workload](incremental-build/README.md) generates 1, 50 and 500 source files,
changes one input at a time and compares each result against a clean compilation.
The [editor latency test](../editors/vscode/README.md) measures stdio round trips separately.

## Immediate LINQ queries

Compare the [array workload](linq-pipeline/README.md) with and without
fusion and with a hand-written loop. The runner checks full process
output on five input distributions, inspects LLVM IR before and after
Clang optimization, and records managed allocations separately from timing.

## Loopback HTTP at scheduled arrival rates

Use the [listener workload](listener_capacity.py) to measure short and
persistent connections, fixed responses and JSON. Read the [method](../docs/listener-capacity.md)
before interpreting the [0.22 and 0.23 exploratory curves](results/listener-0.23/README.md).
The existing concurrent API workload remains a closed-loop experiment.

## Byte views over PNG headers

Use two CSharpX compilers that support `ReadOnlySpan<byte>` and GC profiling
(0.20 or later), Python 3 and Clang. Run from the repository root on macOS
or Linux. The measurement harness uses POSIX `wait4` for per-process peak RSS.

```sh
python3 benchmarks/frame_views.py \
  --baseline /path/to/0.20/bin/csxx --compiler target/release/csxx \
  --headers 100000 --warmups 3 --rounds 30 --output target/frame-views.json
```

Both compilers build the [same source](frame-views/Program.csxx) with
`csxx build --release` in separate temporary directories. The program reads
the entire batch into one array and slices it into 33-byte views. As in
[FrameInspector](../examples/FrameInspector/Program.csxx), it checks each
PNG signature, IHDR length and type, CRC32 and dimensions. It sums the
checked RGBA16 buffer sizes. The workload ends at the header and never
decodes pixels.

The runner generates all headers deterministically with Python and
`zlib.crc32`. The default batch contains 3,300,000 bytes and the expected
total is 1,679,550,026,624. Both executables must reject a corrupt checksum
before timing. Every valid run must exit successfully, write the expected
total and leave stderr empty. For a quick check, pass `--headers 500
--warmups 1 --rounds 2`.

Each round runs both programs once, reversing their order on alternate
rounds. Timings include process startup, file I/O with a warm cache,
validation, output and exit. Use an even number of measured rounds to
balance the order. The JSON report records the inputs and hashes, compiler
versions, binary sizes, raw samples, median elapsed time, throughput and
peak RSS. A positive paired reduction means the candidate took less time
in the median pair. The 95% interval resamples complete pairs.

A separate run per compiler enables `CSXX_GC_PROFILE`. The runner fails if
the candidate allocates more managed objects than the baseline. Allocated
bytes include arguments such as the temporary input path. Compare timings
under the same host conditions and interpret them for this workload only.
