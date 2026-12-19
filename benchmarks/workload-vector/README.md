# Request logs in 0.32

The benchmark aggregates one million tab-separated rows into per-route
totals. It measures a full process, including startup, input, validation,
grouping, output and exit. The two questions are how much a compiler
upgrade changes an existing program and what a redesigned parser can do.

## Reproduce

Use macOS or Linux with Python 3.10+, Clang and a Rust toolchain supporting
edition 2024. For the optional baseline, build a separate copy of
[0.31 at 49ed959](https://github.com/CSharpX/csharpx-lang/tree/49ed9594c731d44c9c7b8d76d8c4542a56692113)
and save its compiler as `/path/to/0.31/csxx`. Omit the baseline flag for
current-only measurements.

```sh
cargo build --locked --release
python3 -B benchmarks/log_native.py --compiler target/release/csxx \
  --baseline /path/to/0.31/csxx --rows 1000000 --output target/native-log.json
cargo test --locked --test log_blocks --test vector32 --test codegen32
```

The [driver](../log_native.py) compiles CSharpX in Release with Clang
`-O2` and builds Rust with `rustc --edition=2024 -C opt-level=2`.
All binaries use the same host stripping policy. The runner sets
`CSXX_WORKERS=8`. The serial parser does no partition work. The parallel
programs use eight tasks or eight scoped threads. Each program gets the
same immutable [log-v1 input](../workload/README.md). The runner verifies
both fixture digests and compares every row and column with an independent
oracle after every invocation.

* Compare `previous_block` and `block` to isolate the compiler and bundled
  runtime change on [unchanged source](../workload-block/Program.csxx).
  `no_inline` disables the new compiler inlining policy and related TLS
  optimization. LLVM retains its own inliner. `block_control` disables
  the CSharpX array pass. Neither comparison isolates a single instruction.
* [Single](Single/Program.csxx) uses the [shared parser](Library/RequestLog.csxx).
  It scans for control bytes, requires a tab, hashes the borrowed route
  with XXH32 and compares all bytes on a hash match. Only a new key
  requires a UTF-8 decode and copy. Each numeric field checks its digits,
  delimiter and signed 32-bit bound. The two
  [Rust](../workload-span/block.rs) and CSharpX block parsers used for the
  head-to-head comparison reserve room for 1,024 keys per reader. Both can
  grow. Rust uses its standard randomized HashMap. The parsers use
  different hashes and collision policies.
* [Parallel](Parallel/Program.csxx) and [parallel.rs](parallel.rs) cut at
  the first line boundary at or after each nominal byte offset. Each reader
  uses its own file handle, 16 KiB buffer and table. They join and merge all
  partial aggregates before printing. This mode requires a stable seekable
  file and uses additional CPU and memory. It cannot partition a pipe.

The driver executes three warmup rounds and two measured rotations of
all variants, one forward and one in reverse order. It also runs empty
processes separately. Reported elapsed times include startup. The OS
page cache is warm. GC profiles are separate runs. These are local
measurements, with no universal performance threshold in hosted CI.

## Measured on macOS arm64

[Raw observations, build metadata and profiles](../results/native-0.32/macos-arm64.json)
come from one Apple M5 Pro with 24 GiB RAM, Apple Clang 21 and rustc
1.97.1. The fixture contains 33,428,723 bytes and 128 routes. There were
26 measured rounds per variant. Values below are medians. RSS and binary
size use KiB. CPU includes user and system time across threads.

| Variant | Wall ms | CPU ms | Million rows/s | Empty ms | Peak RSS | Binary |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| CSharpX Single | 34.95 | 34.19 | 28.62 | 1.42 | 1,888 | 118.6 |
| Rust block | 35.49 | 34.42 | 28.18 | 1.57 | 1,840 | 398.1 |
| CSharpX Parallel | 10.73 | 56.81 | 93.20 | 1.50 | 2,864 | 135.0 |
| Rust parallel | 8.49 | 44.51 | 117.85 | 1.60 | 3,216 | 418.7 |

Single took 33.73 to 44.78 ms. It finished under 40 ms in 24 of 26
measured runs. Parallel took 9.74 to 16.24 ms. The median paired
reduction in wall time from Rust block to Single was 1.33% with a
95% bootstrap interval of −0.40% to 2.84%. That interval includes
zero. Parallel took 24.67% longer than the eight-thread Rust reader
on paired rounds, with an interval of 22.31% to 27.95%. The runner
resamples whole rounds 2,000 times with a fixed seed.

| Same block source | Wall ms | Managed allocations |
| --- | ---: | ---: |
| 0.31 | 61.34 | 2,727 |
| 0.32, array pass disabled | 137.44 | 2,727 |
| 0.32, inline policy disabled | 47.97 | 2,727 |
| 0.32, defaults | 40.95 | 2,727 |

The median paired improvement across compiler versions was 33.50%
(95% interval 31.73% to 34.49%). The new Single parser then reduced
elapsed time by a further 15.31% on paired rounds. The unchanged text
program took 101.34 ms on 0.32 with 2,002,465 managed allocations. The
new Single parser used 2,702. These counts exclude native allocations.
The controls overlap and their percent changes cannot be added.
