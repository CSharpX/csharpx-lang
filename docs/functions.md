# Delegates, closures and LINQ

Run `csxx run examples/Analytics --release` from the repository or an extracted SDK.
The [example](../examples/Analytics/Program.csxx) processes four request timings on two jobs.
Pass `-- '[1,40,39,50]'` to supply another JSON array. The slow group starts at 40 ms.
With the default input it prints `All requests: 155 ms` and `Slow requests: 100 ms`. These are the sums of
the sample timings. Each job builds its own query, awaits a timer and enumerates
the query on resumption.

## Delegates

Use `System.Func<T1, ..., TResult>` for a return value and `System.Action` or
`System.Action<T1, ...>` for a void result. `Predicate<T>` takes one value and
returns `bool`. `Comparison<T>` takes two values and returns `int`. Named
delegates have their own type identity, including each closed generic type.

```csharp
using System;

Transform<int> square = static n => n * n;
Func<int, int> twice = MathOps.Double;
Action<int> print = Console.WriteLine;
print(square(3));
print(twice.Invoke(4));

delegate T Transform<T>(T value);

static class MathOps
{
    public static int Double(int n) => n * 2;
}
```

This prints 9 and 8 on separate lines. Invocation accepts positional value
arguments. A target delegate supplies the types of unannotated lambda
parameters. A standalone expression such as `var f = (int n) => n + 1;`
provides its own parameter types. Expression lambdas, blocks, anonymous
methods with an explicit parameter list and compatible method groups all
produce callable objects. See [generic method inference](generic-inference.md)
for function arguments with dependent input and result types.

## Captures

```csharp
using System;

int count = 0;
Func<int, int> add = n => count += n;
Action show = () => Console.WriteLine(count);
add(2);
count += 7;
show();
```

This prints 9. Captured initialized locals and value parameters live in shared
GC-traced cells. Returning a closure keeps its cells alive. Sibling closures
observe each other's writes. A `for` loop shares its counter, while a
`foreach` loop supplies a fresh read-only value at each iteration.
Converting `obj.Method` to a delegate stores the current receiver. Writing
`() => obj.Method()` reads the captured variable at invocation time.

A `static` lambda cannot capture an outer variable or `this`. Capturing a
`ref` or `out` parameter, pointer or uninitialized local is rejected.
An `out int n` declaration at the call site creates an ordinary local.
After the call, closures can read and update that same local. This also
works for `out var n` when the overloads agree on its type. For example,
`int.TryParse(text, out var n); Func<int> next = () => ++n;` shares
the counter with its caller. Short-circuit paths that skip the call
still require definite assignment before capture.

A closure can live across `await` in one job and can reach the caller as part
of a completed task result. [Worker closures](tasks.md#worker-closures)
support shared scalar and string bindings, scalar array elements and
cancellation handles. `Task.Run` also accepts an unchanged local `Action`
or `Func<TResult>` initialized with a parameterless lambda. General async
delegates, events, expression trees, by-reference delegate parameters and
full overload resolution for method groups are outside this subset.

## Multicast calls

```csharp
using System;

Action<int> log = n => Console.WriteLine(n);
Action<int> doubled = n => Console.WriteLine(n * 2);
Action<int> listeners = log + doubled;
var saved = listeners;
listeners -= log;
saved(3);
listeners(4);
```

This prints 3, 6 and 8. Combining delegates of the same type creates an
immutable list in left-to-right order. Subtraction removes the last matching
contiguous sequence. Removing every entry yields `null`. A call returns the
last result, and an exception skips the remaining entries. `GetInvocationList()`
returns a fresh typed array. `+=` and `-=` support locals and simple fields.
Use a local for an indexed receiver or a receiver with side effects.

Equality compares entries in order. Method groups use the statically bound
owner, method name and receiver identity. Separate lambda allocations have
distinct identities. Conversions through different static types, virtual
overrides and generic method groups can differ from .NET delegate equality.
There is no reflection-based `Delegate` API.

## LINQ to objects

Import `System.Linq`. Use a vector, `List<T>` or `IEnumerable<T>` as the input.
The compiler binds the supported extension syntax to native specializations
of `Enumerable`. Direct calls such as `Enumerable.Where(values, n => n > 0)`
work too. The standard library implements the operators in CSharpX.

```csharp
using System;
using System.Linq;

int[] values = [3, 2, 1, 3, 2, 4];
int minimum = 3;
var query = from n in values
            where n >= minimum
            orderby n descending
            select n * 10;
Console.WriteLine(query.First());
minimum = 2;
Console.WriteLine(query.Sum());
foreach (var bucket in values.GroupBy(n => n % 2))
    Console.WriteLine($"{bucket.Key}={bucket.Count()}");
```

This prints 40, 140, `1=3` and `0=3`. Query construction stores the source
and delegates. Enumeration reevaluates the predicate using the current
minimum. Each enumeration gets an independent cursor.

### Filtering, projection and integer totals

`Where` and `Select` validate their arguments when called. They run the
callbacks when a consumer asks for a value. For an array, each step reads
the current element once, invokes the predicate and sends the saved value
to the selector only for a match. Writes to later elements are visible on
subsequent steps. Saving a query and calling `Sum()` twice runs the
callbacks again, including any side effects.

```csharp
using System;
using System.Linq;

int[] values = [int.MaxValue, 1, -1];
try
{
    Console.WriteLine(values.Where(x => x != 0).Select(x => x).Sum());
}
catch (OverflowException)
{
    Console.WriteLine("overflow on the second addition");
}
```

Starting in 0.24, `Sum` checks every addition for `int` and `long` and
throws `OverflowException` at the first overflowing prefix. In 0.23 this
raised `InvalidOperationException`. Here the third element cannot cancel
the overflow because enumeration has already stopped. An empty input or
a filter with no matches yields zero.

An enclosing `unchecked` block does not disable the check inside `Sum`.
Arithmetic in the selector follows its own lexical context. For example,
`x => x * 2` wraps to `-2` for `int.MaxValue` in the default context, while
`x => checked(x * 2)` throws before that result can enter the total.
Predicate and selector exceptions propagate immediately.

### Immediate array queries

Starting in 0.24, an immediate `Where(...).Select(...).Sum()` on an
`int[]` or `long[]` can run in a single native loop. A matching
`Where(...).Sum(selector)` has the same bound form. The projection
must return `int` or `long`. For example, [RewardPoints](../examples/RewardPoints/README.md)
uses this form to compute a per-purchase reward.

```csharp
int total = payments.Where(cents => cents > 0)
                    .Select(cents => (cents / 100) * 2)
                    .Sum();
```

The compiler matches resolved standard library calls and fresh unary
lambda or method group wrappers. It retains any captured cells. It
skips allocation of a callable object only if its body never uses the
receiver and its construction has no observable work. The query still
runs the original callbacks. Their checked and unchecked contexts are
independent of the checked accumulation.

The iterator path remains available for stored queries, lists, other
sequence sources, indexed callbacks, delegate variables, factories,
floating-point totals and additional operators. In particular, the
compiler never moves a sum back to the point where a query was stored.

Use `csxx emit-ir examples/RewardPoints` and look for
`; csxx.linq.array.sum` to identify a generated loop. Set
`CSXX_LINQ_FUSION=0` when compiling to disable this pass. The flag
affects compilation only. The [measurement harness](../benchmarks/linq-pipeline/README.md)
checks both paths and a hand-written loop.

### Joins and continuations

Use additional `from` clauses for correlated sources. A `let` expression
computes a value once per row. A `join` uses `on ... equals ...` with the
outer key on the left. Add `into` to keep all matching inner values as a
sequence. A second `from` with `DefaultIfEmpty` keeps unmatched rows.

```csharp
using System;
using System.Linq;

int[] ids = [2, 1, 4];
string[] names = ["a", "ab", "b", "cd"];
var rows = from id in ids
           join name in names on id equals name.Length into matches
           from name in matches.DefaultIfEmpty("?")
           let label = id + ":" + name
           orderby id, name descending
           select label;
Console.WriteLine(string.Join(",", rows.ToArray()));
```

The output is `1:b,1:a,2:cd,2:ab,4:?`. A grouped join keeps the outer
range variables. Both `select expression into x` and
`group value by key into g` start a fresh scope with just `x` or `g`.
The next clauses can filter, sort and project that result. Query range
variables must be untyped. Each `orderby` accepts multiple keys with
individual `ascending` or `descending` directions.

### Supported operators

| Operations | Behavior |
| --- | --- |
| `Range`, `Repeat`, `Empty<T>`, `AsEnumerable` | Produce a sequence. |
| `Where`, `Select`, `TakeWhile`, `SkipWhile` | Stream values with an optional zero-based index as the second lambda parameter. |
| `SelectMany` | Flatten vectors, lists or sequences. Accept an optional index in the collection selector and an optional binary result selector. |
| `Take`, `Skip`, `Concat`, `Append`, `Prepend`, `DefaultIfEmpty` | Stream a window, combine inputs or supply one fallback value for an empty source. |
| `SkipLast`, `TakeLast`, `Chunk` | A ring buffers up to the requested tail length. `Chunk` returns independent arrays and permits a shorter final batch. |
| `Distinct`, `Union`, `Except`, `Intersect` and their `By` forms | Preserve first occurrences. `ExceptBy` and `IntersectBy` take a sequence of keys as the second source. |
| `Join`, `GroupJoin`, `LeftJoin`, `RightJoin` | Match keys with a hash index. Ignore null keys. Outer joins supply `default(T)` on the unmatched side. Right joins enumerate in right-source order. |
| `Zip` | Combine two sources with a binary selector, stopping at the shorter source. |
| `Order`, `OrderDescending`, `OrderBy`, `OrderByDescending`, `ThenBy`, `ThenByDescending`, `Reverse` | Buffer each enumeration. Secondary keys require an ordered source. Sorting is stable and evaluates each key once per row per level. |
| `CountBy`, `AggregateBy` | Produce `KeyValuePair` entries in first-key order. `AggregateBy` accepts a fixed seed or a seed selector invoked once per distinct key. Null keys throw during enumeration. |
| `GroupBy` | Accept a key selector, optional element selector and optional result selector `(key, items) => ...`. Preserve group order by first key occurrence and source order within groups. |
| `ToArray`, `ToList`, `ToDictionary`, `ToLookup` | Materialize immediately. Dictionary and lookup accept a key selector and optional element selector. Duplicate or null dictionary keys throw. Lookup accepts null keys and returns an empty sequence for an absent key. |
| `Any`, `All`, `Contains`, `SequenceEqual`, `Count`, `LongCount` | Quantifiers and equality tests short-circuit. Both counts and `Any` accept an optional predicate. |
| `First`, `Last`, `Single`, `ElementAt` and their `OrDefault` forms | Use a zero-based `int` index for `ElementAt`. The other methods accept an optional predicate and their `OrDefault` forms accept an explicit fallback. Multiple matches still fail for `SingleOrDefault`. |
| `Sum`, `Average`, `Min`, `Max`, `MinBy`, `MaxBy` | Integer sums are checked. Float totals use a double accumulator. String extrema skip nulls. Key-based extrema keep the first tied item. |
| `Aggregate` | Fold with a binary function. The seeded form also accepts a final result selector. |

### Execution and limits

* A list source is copied when its cursor opens. Later enumerations see later
  mutations. An active cursor does not perform .NET list version checks.
  Vectors are read directly.
* `IEnumerable<out T>` and `IEnumerator<out T>` support reference covariance, and iterator methods returning `IEnumerable<T>` or `IEnumerator<T>` support lazy `yield return` and `yield break` sequences (for async streams, use `async IAsyncEnumerable<T>` and `await foreach`; see [native tasks](tasks.md)).
  The LINQ cursor exposes `Current()` as a method. `IGrouping<K, T>`,
  `IOrderedEnumerable<T>` and `ILookup<K, T>` are concrete native classes.
  `IQueryable` and expression-tree providers remain outside the subset.
* Ordering accepts signed numbers, enums, booleans and strings. String
  comparison uses ordinal UTF-16 code units. NaNs precede numbers when
  sorting in ascending order. Equality and hashing use native dictionary
  semantics, including structural equality for structs.
* With well-distributed hashes, `Distinct` and `GroupBy` take expected
  linear time. `Distinct` stores one entry per key and streams results.
  `GroupBy` stores all rows. `ToLookup` takes a reusable snapshot.
  For reports, `rows.CountBy(r => r.Category)` and
  `rows.AggregateBy(r => r.Category, 0, (sum, r) => sum + r.Amount)`
  retain only a running value per distinct key. Both scan the source
  at enumeration time and rebuild the totals on each pass.
  A join indexes the inner input once per enumeration after the first outer
  row is available. A right join swaps these roles. Stable merge sorting
  uses linear temporary storage per key level.
* Null inputs to `Where`, `Select` and `Sum` still raise
  `InvalidOperationException`. .NET uses `ArgumentNullException`.
  Invalid cardinality and integer accumulator overflow in `Average`
  also use `InvalidOperationException` in CSharpX.
* Custom comparers, tuple-returning `Zip`, `Cast`, `OfType` and `ToHashSet`
  are outside this subset. Use a typed `Func`
  to disambiguate overloaded method groups. Unsupported overloads can
  produce `CSXX2026`, and incompatible delegates can produce `CSXX2025`.

### Verification

Run `cargo test --locked --test functional --test linq_values --test linq_collections --test linq_semantics`
for native regressions. The [compatibility fixtures](../tests/compatibility/match)
also run against Roslyn. Use `python3 tools/verify_compat.py --prefix linq_sum_`
after building the compiler for the focused callback, overflow and rejection cases.

For a focused high-cardinality benchmark, run the following from a checkout.

```sh
cargo build --locked --release
python3 benchmarks/linq.py --baseline /path/to/previous/csxx
```

Omit `--baseline` for a single compiler or use `--compiler` for another
current binary. Both compilers build the same native Release program. Each
integer key occurs twice, in forward then reverse order. The script checks
every checksum and reports median wall time over seven measured runs after
one warm-up per configuration. It alternates the order of the binaries.
Timing includes process startup, input creation and exit. The two default
sizes are 8,192 and 16,384 keys. These measurements cover only this integer
workload and exclude compilation.
