# Eight-worker request logs in 0.34

[Local](Local/Program.csxx) reuses one 64 KiB read buffer and one route
table per worker. Eight tasks claim 64 ranges of an immutable seekable
file. A cut moves forward to the next line start when it falls inside a
record. Each task retains its counts by range. Joining before adding
counts through the earliest failure preserves the global error line,
including completed rows in the failing range. Invalid input produces
no aggregate output.

The [parser](Library/RequestLog.csxx) checks delimiters, numeric ranges
and UTF-8. For 8 through 16 bytes, the first and last eight bytes cover
the key. The worker uses those words to pick one of 2,048 slots. A hit
requires **both words and the byte length**. On a miss the full key goes
through the ordinary XXH32 dictionary. Replacing a slot leaves totals in
the dictionary. Large working sets can miss on most accesses. The
additional memory and checks may hurt on different route distributions.
The [Lean models](../../formal/README.md) cover key equality, retention
and range accounting under explicit assumptions.

[Optimized Rust](local.rs) uses scoped threads, an atomic range counter,
the same cuts, buffer sizes, key test, slot function and capacity. It
stores stable indices into a vector alongside a standard HashMap. Rust
and CSharpX differ in allocation, map layout, parsing, overflow checks
for accumulated totals and malformed-input diagnostics. Both parse every
row, validate new keys and print all six statistics for every group.

## Reproduce

Use macOS or Linux, Python 3.10+, Clang and Rust supporting edition 2024.
For the optional historical control, build the release compiler at
[a5e7d8a](https://github.com/CSharpX/csharpx-lang/tree/a5e7d8a54e24cb59649e823e4856d4eb13d724b0)
in another checkout. Its SDK predates BinaryPrimitives. Pass that
checkout's reader too, or omit both baseline arguments.

```sh
cargo build --locked --release
git show a5e7d8a:benchmarks/workload-vector/Library/RequestLog.csxx > target/RequestLog033.csxx
python3 -B benchmarks/log_native.py --multicore --compiler target/release/csxx \
  --baseline /path/to/0.33/csxx --baseline-library target/RequestLog033.csxx \
  --groups 2 --output target/log-local.json
cargo test --locked --test log_blocks --test binary34
```

The [driver](../log_native.py) builds without the CSharpX build cache,
uses Clang `-O2` and `rustc --edition=2024 -C opt-level=2`, strips both
binaries, verifies fixture hashes and compares every output against a
Python oracle. Each batch includes three warmups and 36 measurements
per program with rotating order and its reverse. The input contains
1,000,000 lines, 33,428,723 bytes and 128 routes. The OS page cache is
warm. Wall time includes process startup, workers, file reads, parsing,
merging, printing, shutdown and exit. Empty runs and GC profiles are
separate. No time is subtracted.

## Results on Apple M5 Pro, 24 GiB, macOS arm64

The first batch ran in the host command runner with hardware metadata
access. The other three used the restricted workspace runner on the
same machine. That runner could not query CPU or RAM via sysctl. All
four batches have identical Local and Rust executable digests, Apple
Clang 21.0.0 and rustc 1.97.1. Scheduling, power and competing activity
were uncontrolled. The timing difference between runners has no
established cause. Each row links to all timings including slow runs.

| Batch | 0.33 fixed ms | 0.34 fixed ms | 0.34 Local ms | Rust Local ms | Local runs below 8 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| [Host 1](../results/native-0.34/log-macos-arm64-1.json) | 13.810 | 14.703 | 10.638 | 9.356 | 0/36 |
| [Workspace 2](../results/native-0.34/log-macos-arm64-2.json) | 8.814 | 9.331 | 6.543 | 6.087 | 36/36 |
| [Workspace 3](../results/native-0.34/log-macos-arm64-3.json) | 8.665 | 9.395 | 6.542 | 5.981 | 35/36 |
| [Workspace 4](../results/native-0.34/log-macos-arm64-4.json) | 8.817 | 9.302 | 6.524 | 5.990 | 36/36 |

Pooled medians for batches 2 through 4 follow. CPU sums user and
system time across threads. RSS is peak resident memory per process.

| Variant | Wall ms | CPU ms | Empty ms | RSS KiB | Binary KiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| 0.33 fixed | 8.771 | 44.95 | 1.28 | 2,864 | 135.14 |
| 0.34 fixed | 9.363 | 47.69 | 1.30 | 2,912 | 135.16 |
| 0.34 dynamic | 8.943 | 51.82 | 1.29 | 4,128 | 135.38 |
| Rust dynamic | 7.633 | 42.33 | 1.42 | 3,216 | 418.70 |
| 0.34 Local | 6.542 | 33.47 | 1.32 | 3,600 | 135.25 |
| Rust Local | 6.019 | 29.90 | 1.38 | 3,600 | 434.75 |

Local took about 25% less wall time than the 0.33 fixed reader and
8.7% more than optimized Rust here. The fixed reader with the new
shared library regressed by 6.7%. The comparison changes both library
and compiler. The gain requires adopting the new reader. The 8 ms
goal was reached in three batches and missed in one. More machines
and route distributions are needed before setting a release threshold.
