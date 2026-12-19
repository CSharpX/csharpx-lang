# Native request logs in 0.31

The question is why cutting managed allocations could make an application
slower. The [existing block scanner](../workload-block/Program.csxx)
already avoids allocating a string on every row. Its delimiter scans
and key comparisons still visit individual bytes many times. Repeating
an out-of-line array lookup on each visit can cost more than the
allocations saved. Compare the **same scanner** with and without the
[optimizer](../../docs/bounds-checks.md), then compare the new
[span version](Program.csxx) and the Rust readers separately.

## Reproduce

Use macOS or Linux, Rust with edition 2024 support, Python 3.10+,
Clang and the usual host linker and strip tools. The optional baseline
compiler for this experiment comes from
[77d2aa0](https://github.com/CSharpX/csharpx-lang/tree/77d2aa004d9b0aaa320eba5ba9f083b9942e1da8).
Build that revision separately or omit `--baseline` for a current-only run.

```sh
cargo build --locked --release
python3 -B benchmarks/log_native.py --compiler target/release/csxx \
  --baseline /path/to/0.30/csxx --rows 1000000 --output target/native-log.json
cargo test --locked --test log_blocks --test utf831 --test bounds31
```

[log_native.py](../log_native.py) builds fresh native executables.
CSharpX uses Release with caching off and Clang -O2. Rust uses
`rustc --edition=2024 -C opt-level=2`. All executables receive the
same host stripping policy. Each invocation reads the same
[fixed input](../workload/README.md) from a regular file, and the driver
compares every column of every output row with an independent oracle.
Input and expected output hashes must also match the frozen fixture.
The driver verifies the relevant calls in the generated CSharpX IR.

| Program | Input and aggregation strategy |
| --- | --- |
| `previous_text`, `text` | Unchanged [ReadLine and Split](../workload/Program.csxx), string keys, standard integer parsing |
| `previous_block`, `block` | Unchanged [16 KiB byte reader](../workload-block/Program.csxx), hand-written decimal loop and borrowed route probes |
| `block_control` | Current compiler with `CSXX_ARRAY_BOUNDS=0`, same input, source and optimization level as `block` |
| `span` | Same block strategy with byte slices, `Utf8Parser.TryParse`, `SequenceEqual` and `CopyTo` |
| `rust` | Original [Rust lines reader](../workload/main.rs) |
| `rust_reuse` | [Reused line buffer](reuse.rs), borrowed route lookup, allocate keys on miss |
| `rust_block` | [16 KiB byte reader](block.rs), checked hand-written decimal loop and borrowed byte-key lookup in Rust's standard HashMap |

The block programs read a path, check key bytes on lookup and validate
UTF-8 when inserting a new route. They reject malformed fields. The
CSharpX block programs use an integer dictionary with collision chains.
The Rust block program uses a randomly seeded map over byte strings.
The line readers receive the file on stdin. Parser policies differ for
invalid data. Only the frozen valid fixture is timed. No comparison here
establishes a general language ranking.

Each sample measures a separate process from spawn through exit. Empty
process time uses `--empty` and is reported separately, without subtraction.
Workload time includes startup, input, aggregation and output. Position
rotates by one program per pair of rounds and reverses in the second
round. With all nine programs, the default is three warm-ups and 18
measured rounds per program. Increase `--groups` for more complete
cycles. The report retains raw samples, peak RSS from wait4, binary
sizes, source hashes and paired estimates from [log_ab.py](../log_ab.py).
The interval uses 2,000 deterministic bootstrap resamples of paired
elapsed reductions. Managed allocation counts come from **separate**
profiled runs and exclude native allocations. The control must preserve
the managed count. CI checks output and invariants on 2,048 rows and
imposes no wall-clock threshold on shared runners.

## Measurement on macOS arm64

[Raw samples, checksums and profiles](../results/native-0.31/macos-arm64.json)
come from one Apple M5 Pro with 24 GiB memory, macOS 26.6.2,
Apple Clang 21 and rustc 1.97.1. The benchmark sandbox denied the
hardware metadata query, recorded in the JSON. CPU model and physical
memory were retrieved separately on that host. The last second of the
run, including separate profiling, overlapped the start of a local test
build. The fixture has 1,000,000 rows, 33,428,723 bytes and 128 routes.
Values below are medians of 18 measured rounds except managed counts
from the single workload profile for each CSharpX build.

| Implementation | Time (ms) | Million rows/s | Empty (ms) | Peak RSS (MiB) | Binary (bytes) | Managed allocations |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 0.30 text | 119.786 | 8.35 | 1.278 | 2.72 | 86,816 | 3,002,464 |
| 0.30 block | 142.795 | 7.00 | 1.333 | 1.80 | 104,736 | 2,727 |
| 0.31 text | 105.741 | 9.46 | 1.201 | 2.84 | 86,848 | 2,002,465 |
| 0.31 block control | 141.772 | 7.05 | 1.336 | 1.79 | 104,736 | 2,727 |
| 0.31 block | 58.719 | 17.03 | 1.315 | 1.80 | 121,184 | 2,727 |
| 0.31 span | 66.775 | 14.98 | 1.289 | 1.80 | 121,344 | 2,727 |
| Rust lines | 101.714 | 9.83 | 1.373 | 1.79 | 408,432 | — |
| Rust reusable line | 72.759 | 13.74 | 1.453 | 1.72 | 408,448 | — |
| Rust block | 34.138 | 29.29 | 1.320 | 1.69 | 407,712 | — |

On 0.30, changing from text to block reduced managed allocations by
99.91% and took 19.2% longer. In 0.31 the paired median reduction
from the block control to the optimized block reader is 58.46%
(95% bootstrap interval 58.31–59.28%). Both allocated exactly
209,831 managed bytes. This isolates the indexing optimization as
a group. The block scanner mostly has dynamic indices, so it benefits
from reusing the array payload and length while **retaining** the range
test. The control disables both caching and static guard elimination.
This comparison cannot assign a separate speedup to the loop proof.

Text improved by a paired 11.87% across compilers, including one fewer
managed temporary per row after the first. The 0.31 block reader now
beats the 0.31 text reader and the Rust reusable-line reader. The closer
Rust block comparison still takes only 34.14 ms against 58.72 ms
for the manual CSharpX scanner and 66.78 ms for the span parser.
The general parser checks a wider integer grammar, and dictionary,
hash, call and error-handling costs differ. More isolation is needed
to apportion that gap. The block optimization also adds 16,448 bytes
to this stripped binary. Reproduce on each target before assuming
similar results.
