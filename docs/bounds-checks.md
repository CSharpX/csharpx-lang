# Bounds checks in scalar loops

The forward loop optimization dates to 0.31. See the [0.32 compiler
guide](codegen32.md) for descending loops, inclusive upper bounds,
guarded field accesses and the byte comparison shortcut.
There is no new source syntax. The following method keeps the array's
normal null check, does one loop comparison per iteration, and omits
the separate comparison for `values[i]` on the ordinary payload path.

```csharp
static long Sum(int[] values)
{
    long total = 0;
    for (int i = 0; i < values.Length; i++)
        total += values[i];
    return total;
}
```

The same rule applies to [scalar spans](byte-views.md), including a
read-only slice. The guard uses the view's own length. Addressing still
uses the start of the slice and the width of its element.

## Conditions for eliminating the comparison

The [analysis](../src/hir/bounds.rs) runs on typed code after the other
rewrites. It identifies slots by number. A local shadowing an outer name
cannot inherit the outer variable's proof.

* The loop initializes an `int` counter to zero and tests
  `i < values.Length`. The step adds exactly one. Both assignments must
  account for all writes to the counter in the entire method.
* The vector or span must be a by-value parameter with no writes, or a
  local initialized once as a complete statement. Neither variable can
  have its address taken or be passed by `ref` or `out`. This includes
  uses in nested statements, catch handlers and cleanup code.
* The access must use that exact counter and that exact collection.
  A different offset, a different collection or `i <= values.Length`
  still requires a check. Methods that can suspend keep ordinary checks.

The proof uses a nonnegative length bounded by `int.MaxValue`. A counter
at the loop head lies in the closed interval from zero to that length.
The guard makes the upper bound strict in the body. Adding one therefore
fits even when the length is `int.MaxValue`. An empty input never takes
the body. See the [Lean arithmetic model](../formal/ScalarSpan.lean)
for the guard, preservation, and counterexamples when a slot changes.
The proofs assume the compiler has classified slots and lengths correctly.
They do not verify the implementation of that classification.

## Dynamic indices and pooled arrays

A scanner often checks a byte for a delimiter, advances its index and
reads another byte. The delimiter might be missing. Such a loop still
needs a bounds check.

In a method containing a loop, [LLVM lowering](../src/llvm/bounds.rs)
can cache a scalar, struct or reference array's length and stable payload at the
parameter or local definition. The original owner remains a GC root. The
[runtime helper](../runtime/csxx.c) follows a worker proxy to its backing
array, without throwing or reading any element. A null receiver or a
pooled byte array has no fast payload. A rental can be returned between
accesses, so a previous successful borrow cannot justify a later one.

For an unproved index the fast path uses an unsigned comparison against
the cached count, or zero when the payload is unavailable. This also
rejects negative indices. The fallback calls the original checked helper
at the original evaluation point. A direct array store still evaluates
its right-hand side before an index fault. A compound update still loads
the old element first. Worker aliases retain their atomic access mode.

The loop proof excludes rectangular arrays, mutable
owners and variables passed by reference. Struct and reference arrays never use
worker proxies or byte pools. This optimization
neither changes the collector nor removes its polling points.

## Reproduce a comparison

`CSXX_ARRAY_BOUNDS=0` disables both optimizations. Changing the flag
invalidates the cached frontend product. Use separate report paths and
compare the same strategy on the same machine.

```sh
CSXX_ARRAY_BOUNDS=0 python3 benchmarks/log_ab.py --compiler target/release/csxx --rows 1000000 --rounds 12 --output target/checked.json
CSXX_ARRAY_BOUNDS=1 python3 benchmarks/log_ab.py --compiler target/release/csxx --rows 1000000 --rounds 12 --output target/optimized.json
cargo test --locked --test bounds31
```

The [block reader](../benchmarks/workload-block/README.md) exercises
dynamic index checks. Its two block strategies share the scanner.
The [integration tests](../tests/bounds31.rs) check both execution and
emitted IR, including invalid indices, mutation, exception order, pool
return and worker access during collection.
