# Request log baseline for CSharpX 0.8

Run on an Apple M5 Pro with macOS 26.6.2, arm64. The [raw measurements](macos-arm64-0.8.json) include the exact build commands, tool versions, data and output hashes, warm-ups and measured samples. See the [workload](../workload) for the source and reproduction steps.

The deterministic TSV contained 100,000 rows, 128 routes and 3,342,792 bytes. All three programs produced the same aggregates as the independent generator. CSharpX and .NET compiled the same source. Rust used its own standard library and equivalent aggregation logic. This workload includes native process startup, input parsing, allocation, dictionary updates, output and shutdown.

| Executable | Rows/s | Whole run (ms) | Empty launch (ms) | Peak RSS (MiB) | Binary (bytes) |
| --- | ---: | ---: | ---: | ---: | ---: |
| CSharpX 0.8.0-alpha.1 | 1,703,900 | 58.689 | 1.169 | 2.69 | 87,472 |
| Rust 1.97.1 | 8,705,032 | 11.488 | 1.312 | 1.77 | 408,432 |
| .NET 10 Native AOT | 6,810,632 | 14.683 | 2.836 | 15.09 | 1,196,864 |

Each timing and memory figure is the median of 12 interleaved samples after three warm-ups per program and mode. Empty launch measures the same executable taking an early exit. These are warm-cache measurements. Executable sizes exclude shared system libraries and debug symbols.

CSharpX had the smallest executable in this run. Its throughput was about 20% of Rust's and 25% of .NET Native AOT's. This comparison includes the costs of each standard library. For example, Rust splits a borrowed line into slices while CSharpX allocates a string array. Identifying a bottleneck requires profiling. The numbers cannot predict other workloads, cold launches or other hosts.
