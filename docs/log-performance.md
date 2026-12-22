# Measuring the request log

The [original program](../benchmarks/workload/Program.csxx) and v1 input are frozen at [the 0.18 source](https://github.com/CSharpX/csharpx-lang/tree/c182ada4455d6b950dae1bc3f29a233a1f1bfd1e/benchmarks/workload). It reads a regular file through stdin, splits each line on tabs, parses three integers, aggregates counts and totals, then prints all groups. The Python generator computes the expected output directly from input numbers. Every trial checks **all columns for every route**, sorted to permit different iteration orders.

See the [0.34 throughput comparison](../benchmarks/workload-vector/throughput.md), [0.33 eight-worker scheduling notes](../benchmarks/workload-vector/multicore.md), and [0.32 serial and parallel experiments](../benchmarks/workload-vector/README.md) for current comparisons against `-O2` Rust.
For the 0.31 compiler and span comparisons, use the
[native block and span experiment](../benchmarks/workload-span/README.md).
It adds a same-source control for the array optimization and measures
a [UTF-8 prefix parser](utf8-parsing.md) with borrowed input.

## Reproduce the measurements

Use a quiet 64-bit macOS or Linux host with Python 3.10+, Clang and a C linker. From the tagged checkout, select an installed 0.19 preview compiler. Supply the optional 0.18 compiler with `--baseline /path/to/0.18/bin/csxx` to measure that release alongside the candidates. The runner reports an absent baseline as unmeasured.

```sh
python3 benchmarks/log_ab.py --compiler csxx --rows 100000 --rounds 12 --output log-ab.json
python3 benchmarks/log_ab.py --compiler csxx --rows 1000000 --rounds 12 --output log-million.json
python3 benchmarks/log_ab.py --compiler csxx --rows 2048 --block-size 3 --output small-block.json
```

The runner checks the SHA-256 of the input and sorted output for 2,048, 100,000 and 1,000,000 rows. It rejects a compiler that fails to generate the expected LLVM calls. The separate [native comparison](../benchmarks/workload/README.md) still measures the unchanged program, Rust and .NET Native AOT.

| Variant | Program | Change |
| --- | --- | --- |
| A · `eager` | Original | Set `CSXX_SPLIT_VIEWS=0` while compiling to materialize all string fields. |
| B · `original` | Original | The default compiler borrows numeric fields from the source string when it proves the array cannot escape. |
| C · `copy` | [Reusable block](../benchmarks/workload-block/README.md) | Scan a reusable byte buffer, parse integer digits directly and copy the route on every record. |
| D · `block` | Reusable block | Hash and compare borrowed route bytes, then store a private copy only on insertion. |

Compare A with B to isolate a compiler change and C with D to evaluate key handling. C and D open a path inside the measured process, use a stricter grammar and include a managed scanner. They change several costs compared with the original. A tiny block increases read calls. High key cardinality reduces the opportunity to reuse keys and a collision chain increases comparison work. Do not attribute all four differences to the compiler.

## How the optimization works

The [HIR pass](../src/split_views.rs) recognizes a local assigned from `Split` with a single ASCII delimiter. It accounts for every reference, including nested calls, loop bodies, catch blocks and cleanup. The local has one defining statement and must feed at least one direct integral `Parse`. The other permitted uses are length and string reads into assignments. Writes, aliases, address-taking, unknown consumers, method arguments and multiple definitions preserve the ordinary array.

A traced instance holds the immutable source string and an array of byte boundaries. In 0.31 a repeated definition in the same frame can reuse this private table if its payload fits within 1 KiB and has room for the new boundaries. A larger table is replaced on the next definition. The runtime checks an index at the original read, parses a bounded byte range with the regular integer parser and allocates strings only for materialized reads. A parse in an untaken branch stays unevaluated. The owner survives suspension and collection. The [regressions](../tests/split_views.rs) compare both compilation paths, including overflow, invalid syntax, range errors, UTF-8, trailing fields and more than 16 delimiters. The compiler can retain a large source longer than eager splitting. Repeated reads of a text field can also copy it repeatedly.

## Interpretation

The JSON includes command lines, binary and source hashes, environment, warm-ups, raw samples and medians. Measured rounds rotate start order and reverse it in the paired round. Each sample covers process creation, warm-cache input, computation, output and exit. `wait4` supplies peak RSS for the process. `repeat` is a second run of the exact same B executable for A/A noise. Paired changes use `1 - second / first` on elapsed times. The interval is the 2.5th to 97.5th percentile of 2,000 resampled medians of paired rounds with a fixed seed. An interval crossing zero does not establish a direction.

[Heap profiles](gc-profile.md) come from separate invocations. Logical bytes per row include headers and all fixed costs. The empty path is reported separately. Fresh bytes, reused bytes, managed live bytes, collector time and process RSS measure different things. The profile is off for ranked timing samples. A missing measurement is never treated as zero. Shared CI validates correctness and records a small smoke run. It does not enforce a small percentage performance gate.
