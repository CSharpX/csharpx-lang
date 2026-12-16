# RewardPoints

Calculate loyalty points for a batch of payments in cents. Every whole
dollar in a positive payment earns two points. The calculation ignores
refunds and zero amounts and rounds down each purchase separately.

```sh
csxx run examples/RewardPoints --release
csxx run examples/RewardPoints --release -- 199 -100 2000
```

The built-in batch prints `Reward points = 92`. The second command awards
2 points for the first purchase and 40 for the last, printing
`Reward points = 42`. Supply signed 32-bit integers. An invalid payment
returns exit code 2. A points total outside the range of `int` returns 3.

## How the compiler treats this code

`Batch.Read` accepts a decoder returning `IEnumerable<T>`. The lambda
returns a `List<int>`, so the compiler infers `T` as `int`. The decoder
runs once and `ToArray` makes a snapshot. That conversion and the list
still allocate memory.

The [immediate array query](../../docs/functions.md#immediate-array-queries)
then reads the payments in order. Since the query is consumed immediately
by `Sum`, the compiler can run its predicate, projection and checked total
in one loop. To inspect this step, run `csxx emit-ir examples/RewardPoints`
and search for `csxx.linq.array.sum`. To compare the iterator path, set
`CSXX_LINQ_FUSION=0` before compiling. Both paths must print the same totals.
