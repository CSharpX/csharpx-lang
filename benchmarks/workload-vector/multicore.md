# Eight-worker request logs in 0.33

## Reproduce

Use macOS or Linux with Python 3.10+, Clang and a Rust compiler supporting
edition 2024. For a paired compiler comparison, save a release build of
[0.32 at 1eaa8ca](https://github.com/CSharpX/csharpx-lang/tree/1eaa8cadd1b3540288c52efee8d6ab6ed1d947bf)
outside the current tree. Omit the baseline argument for a current-only run.

```sh
cargo build --locked --release
python3 -B benchmarks/log_native.py --multicore --compiler target/release/csxx \
  --baseline /path/to/0.32/csxx --groups 2 --output target/log-multicore.json
cargo test --locked --test log_blocks --test gc_profile --test codegen33
```

[Parallel](Parallel/Program.csxx) uses the unchanged 0.32 implementation
with eight line-aligned partitions. [Balanced](Balanced/Program.csxx)
uses eight readers. Each opens its own stream, keeps a local route table
and claims the next of 64 ranges by incrementing a shared counter. The
effective cut is the first line start at or past the nominal offset.
Readers may finish out of order. On a format error, joining all readers
before summing counts through the first failing range preserves the first
bad line number and suppresses partial output. Keep the file immutable.

The [Rust fixed](parallel.rs) and [Rust dynamic](balanced.rs) programs
use the same partition rules and a [checked block reader](../workload-span/block.rs).
The dynamic reader uses scoped threads and a relaxed atomic increment
for unique range IDs. Joining publishes the results. The programs differ
in library calls, map layout, buffering and error reporting. All four
check fields, combine all route totals and write every result.

The [driver](../log_native.py) uses Clang `-O2` through CSharpX release
builds with the build cache disabled, and `rustc -C opt-level=2`. It
checks the input and sorted output SHA-256, then compares every line
of each execution with the Python oracle. It rotates program order and
reverses each rotation. Elapsed time includes process startup, all I/O,
worker creation, parsing, merging, output and exit. Empty runs measure
startup separately. They are never subtracted. Profiles use separate
processes. This repeated-input test normally benefits from the OS page
cache. It does not measure cold storage.

## Observations on macOS arm64

[Raw measurements, profiles and build hashes](../results/native-0.33/macos-arm64.json)
come from an Apple M5 Pro with 24 GiB RAM. The file has 1,000,000 rows,
33,428,723 bytes and 128 routes. There were three warmups and 28 timed
rounds per program. The table gives medians. CPU sums user and system
time across threads. RSS and stripped binary size use KiB.

| Variant | Wall ms | CPU ms | Million rows/s | Empty ms | Peak RSS | Binary |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 0.32 fixed | 28.93 | 117.30 | 34.57 | 4.77 | 2,752 | 135.03 |
| 0.33 fixed | 26.28 | 101.95 | 38.06 | 4.56 | 2,752 | 135.14 |
| 0.33 serialized starts | 26.84 | 101.87 | 37.26 | 4.75 | 2,752 | 135.14 |
| 0.33 inline policy disabled | 29.16 | 114.79 | 34.29 | 4.63 | 2,736 | 135.05 |
| 0.33 dynamic | 26.52 | 104.67 | 37.71 | 4.75 | 3,968 | 135.31 |
| Rust fixed | 28.23 | 112.12 | 35.43 | 5.23 | 3,168 | 418.70 |
| Rust dynamic | 27.21 | 111.89 | 36.75 | 5.27 | 3,168 | 418.70 |

**The 8 ms end-to-end target was missed.** The same host had substantial
swap use and much higher empty process and Rust times than in the
[0.32 experiment](README.md). Compare variants within this session.
The median paired elapsed reduction from 0.32 to 0.33 fixed was 9.50%
(95% bootstrap interval 7.65% to 12.65%, resampling rounds 2,000 times).
Against fixed Rust it was 7.03% (2.95% to 11.27%). Neither the
[worker start control](../../docs/tasks.md#starting-workers) nor the
64-range comparison isolated a clear benefit on this file. The latter
adds seeks and fresh block allocations. `CSXX_INLINE=0` disables
[several optimizations](../../docs/codegen33.md) together. Do not add
the controls' effects or generalize the ranking to other machines.

The [GC experiment](../../docs/gc-pause.md) uses a different workload.
The default GC policy was in effect for every log run.
