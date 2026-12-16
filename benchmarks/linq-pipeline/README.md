# Immediate array queries

Measure an integral filter, projection and checked sum on Linux or macOS.
The [runner](../linq_pipeline.py) copies the [driver](Program.csxx) and
exactly one of [Query.csxx](Query.csxx) or [Loop.csxx](Loop.csxx) into
each temporary project. The two implementations export the same method.
The older [lookup benchmark](../linq.py) measures distinct keys and groups.

Run from the repository root with Python 3.10+, Clang and a built compiler.
Use a new output file and a new directory for saved IR.

```sh
python3 -B benchmarks/test_linq_pipeline.py
python3 -B benchmarks/linq_pipeline.py --compiler target/release/csxx \
  --smoke --require-fusion --output target/linq-smoke.json
python3 -B benchmarks/linq_pipeline.py --compiler target/release/csxx \
  --baseline /path/to/0.23/bin/csxx --require-fusion \
  --ir-dir target/linq-ir --output target/linq.json
```

See [recorded 0.24 measurements](../results/linq-0.24/README.md) for
the five distributions, paired results and allocation counts on macOS arm64.

## What changes

| Variant | Source | Compiler |
| --- | --- | --- |
| `baseline` | Query | Optional previous SDK, default settings |
| `unfused` | Query | Current SDK with `CSXX_LINQ_FUSION=0` |
| `current` | Query | Current SDK, default settings |
| `manual` | Loop | Current SDK, default settings |

Use `unfused` and `current` to isolate the optimization. An SDK comparison
also includes changes to the compiler, library and runtime. In particular,
0.23 threw a different exception on integral sum overflow. All input totals
fit in a signed 32-bit integer. The manual loop doubles with normal arithmetic
and checks only the addition. The [semantic fixtures](../../tests/linq_values.rs)
exercise exceptional inputs separately.

The driver builds one deterministic integer array per process. The five
cases are empty, none positive, all positive, sparse (every 97th element)
and mixed (51 of each 101 elements). Each pass moves one element away from
the filter boundary, preserving which indices match. The program prints
the weighted initial checksum and the weighted sum of pass totals. Python
checks the complete output, including warmups and profiled runs. It computes
the totals using unbounded integers and updates them from the change at
one index. The input digest is for the Python reference array serialized
as signed little-endian 32-bit integers before mutations.

## Reading results

- Defaults are 131,072 values in each nonempty case and 24 full scans per
  process. Change these with `--length` and `--passes`. The runner launches
  two warmup and twelve measured processes per case and variant. It
  reverses each adjacent pair of rounds and rotates the starting position.
  Use `--warmups` and `--rounds` to change the counts. Smoke runs use 257
  values, three scans, one warmup and one measured process.
- Timings include launch, array setup, mutations, all scans, output and exit.
  The denominator for `ns_per_input` includes rejected elements. Empty input
  has a null per-element cost. For at least six rounds the report gives
  the median of `1 - current / other` across paired rounds and a bootstrap
  interval. Inspect the individual samples and repeat the comparison on an
  idle host. Smoke runs only check the harness and generated code.
- The runner checks the `emit-ir` bytes against the actual Release build
  input and separately saves module statistics after Clang `-O2`. The
  counts of conditional branches and allocation call sites include cold
  paths. Their dynamic execution frequencies can differ. A separate
  [managed heap profile](../../docs/gc-profile.md) records whole-process
  allocation totals for each case and variant, including fixed overhead.
- `--require-fusion` requires a single transformation marker in the current
  query and fewer managed allocations than with fusion disabled for every
  input pattern. It imposes no speed threshold. Stored queries, callback
  side effects and repeated enumeration have their own semantic tests.
