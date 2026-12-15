# Request log measurements

## CSharpX 0.11 preview

The [0.8 retest](macos-arm64-0.8-retest.json) and [0.11 run](macos-arm64-0.11.json)
used the same Apple M5 Pro on macOS 26.6.2, arm64, and the same tool versions.
The CSharpX baseline came from `ff571b9`. Both runs used the unchanged
[benchmark sources and runner](../workload), including one shared C# source
for CSharpX and Native AOT. The 100,000 input rows covered 128 routes and
3,342,792 bytes. The input hash and normalized aggregate hash matched across
both runs. All measured invocations passed the reference output check.

| Executable | Rows/s | Whole run (ms) | Empty launch (ms) | Peak RSS (MiB) | Binary (bytes) |
| --- | ---: | ---: | ---: | ---: | ---: |
| CSharpX 0.8.0-alpha.1 retest | 1,704,904 | 58.655 | 1.252 | 2.68 | 87,472 |
| CSharpX 0.11.0-alpha.1 | 5,046,417 | 19.816 | 1.404 | 2.70 | 87,760 |
| Rust 1.97.1 | 8,570,101 | 11.668 | 1.427 | 1.77 | 408,432 |
| .NET 10 Native AOT | 6,721,901 | 14.877 | 3.008 | 15.08 | 1,196,864 |

CSharpX used Clang `-O2` and Rust used `-C opt-level=2`. The .NET 10.0.405
SDK published a self-contained native Release build with ILCompiler 10.0.16.
Each run rotated the three executables for 12 measured rounds after three
warm-ups per mode. Values are medians. The first row comes from the
separate baseline run. The remaining rows were measured together.
Empty launch takes an early exit from the same executable. All runs used
warm caches. Peak RSS is measured per workload process. Stripped binary
sizes exclude shared libraries.

Throughput rose by **2.96×** over the retest. CSharpX reached about 59% of
Rust throughput and 75% of Native AOT throughput on this input. Median
empty launch time increased by 0.152 ms, median peak RSS grew by 24 KiB
and the executable grew by 288 bytes. The startup ranges overlap.
These timings describe this workload and machine only. The
[runtime notes](../../docs/performance.md) include a separate comparison
holding the LLVM module fixed.

## Original 0.8 baseline

Run on an Apple M5 Pro with macOS 26.6.2, arm64. The [raw measurements](macos-arm64-0.8.json) include the exact build commands, tool versions, data and output hashes, warm-ups and measured samples. See the [workload](../workload) for the source and reproduction steps.

The deterministic TSV contained 100,000 rows, 128 routes and 3,342,792 bytes. All three programs produced the same aggregates as the independent generator. CSharpX and .NET compiled the same source. Rust used its own standard library and equivalent aggregation logic. This workload includes native process startup, input parsing, allocation, dictionary updates, output and shutdown.

| Executable | Rows/s | Whole run (ms) | Empty launch (ms) | Peak RSS (MiB) | Binary (bytes) |
| --- | ---: | ---: | ---: | ---: | ---: |
| CSharpX 0.8.0-alpha.1 | 1,703,900 | 58.689 | 1.169 | 2.69 | 87,472 |
| Rust 1.97.1 | 8,705,032 | 11.488 | 1.312 | 1.77 | 408,432 |
| .NET 10 Native AOT | 6,810,632 | 14.683 | 2.836 | 15.09 | 1,196,864 |

Each timing and memory figure is the median of 12 interleaved samples after three warm-ups per program and mode. Empty launch measures the same executable taking an early exit. These are warm-cache measurements. Executable sizes exclude shared system libraries and debug symbols.

CSharpX had the smallest executable in this run. Its throughput was about 20% of Rust's and 25% of .NET Native AOT's. This comparison includes the costs of each standard library. For example, Rust splits a borrowed line into slices while CSharpX allocates a string array. Identifying a bottleneck requires profiling. The numbers cannot predict other workloads, cold launches or other hosts.
