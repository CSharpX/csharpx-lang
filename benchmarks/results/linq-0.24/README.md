# Array query measurements for 0.24

These [raw samples](macos-arm64.json) cover the specific integer pipeline
`numbers.Where(x => x > 0).Select(x => x * 2).Sum()`. Both SDKs used
native Release builds on an Apple M5 Pro with 24 GiB RAM, macOS 26.6.2
arm64 and Apple Clang 21. The 0.23 baseline came from
[cf6ec3e](https://github.com/CSharpX/csharpx-lang/commit/cf6ec3e537757ec930cd0bed03dde10fc8ac9ca2).
The report includes compiler, source, driver, binary and IR digests.

## Elapsed time

Each cell shows median whole-process milliseconds across twelve runs after
two warmups. Each program generates 131,072 integers for nonempty cases
and scans the array 24 times. Times include startup, input generation,
observable input changes between passes, output and process exit as
described in the
[method](../../linq-pipeline/README.md). The runner checks both printed
numbers for each process, including warmups and separate allocation runs.

| Input | 0.23 | 0.24 fusion off | 0.24 default | 0.24 manual loop |
| --- | ---: | ---: | ---: | ---: |
| Empty | 1.615 | 1.692 | 1.725 | 1.727 |
| None positive | 15.091 | 15.059 | 3.109 | 6.725 |
| All positive | 34.751 | 34.437 | 3.369 | 7.009 |
| Every 97th positive | 15.782 | 15.688 | 3.564 | 6.924 |
| 51 of 101 positive | 27.199 | 26.755 | 3.823 | 7.998 |

The paired reduction for the mixed case was 85.5% with a 95% bootstrap
interval of 85.3% to 86.2% comparing the same compiler with fusion off and
on. For an empty array the interval spans zero. The test cannot establish
an improvement there. These measurements do not describe stored queries,
general LINQ performance or other systems.

## What changed

The original query already streamed. Its source, filter, projection,
three cursors and two callbacks accounted for eight allocations per pass.
Separate heap profiles recorded 201 managed allocations per process with
fusion disabled and 9 with it enabled, matching the manual loop. The nine
include program setup and output. Median peak RSS in the mixed case was
2,113,536 bytes with fusion off and 2,031,616 bytes with fusion on.

| Whole module or executable | 0.24 fusion off | 0.24 default | 0.24 manual loop |
| --- | ---: | ---: | ---: |
| LLVM IR bytes after `-O2` | 56,176 | 14,337 | 9,048 |
| Conditional branch sites after `-O2` | 74 | 16 | 11 |
| Object allocation sites after `-O2` | 17 | 1 | 0 |
| Executable bytes | 70,168 | 70,120 | 53,272 |

In the optimized IR, the fused kernel checks the first address after
checking for an empty array. Its loop uses `getelementptr` and a scalar
load. The checked sum still uses `llvm.sadd.with.overflow.i32`. The
ordinary `foreach` loop retains per-element calls to `csxx_at`. This
explains a source of extra work in the manual version. Its executable
is smaller. Static site counts include exception paths and should not
be interpreted as dynamic branch counts.

Run the [benchmark](../../linq-pipeline/README.md) with `--baseline`,
`--require-fusion` and `--ir-dir` to reproduce the four variants. Inspect
the generated `current.O2.ll`, `unfused.O2.ll` and `manual.O2.ll`.
