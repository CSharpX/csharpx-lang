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
`ref` or `out` parameter, pointer or uninitialized local is rejected. To
capture a parse result, use `int n = 0; int.TryParse(text, out n);` before
creating the closure. A declaration embedded in `out int n` or `out var n`
cannot be captured in this preview.

A closure can live across `await` in one job and can reach the caller as part
of a completed task result. Worker inputs still follow the
[isolated heap rules](tasks.md#expression-lambdas). Passing a live closure
into `Task.Run` would share mutable state between collectors and is rejected.
Async lambdas, events, expression trees, delegate variance, reference
parameters and full overload resolution for method groups are outside this
subset.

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
minimum. Each enumeration gets an independent cursor. The query syntax
accepts one `from`, `where` clauses, a single `orderby` key per clause and a
terminal `select` or `group value by key`.

| Operations | Behavior |
| --- | --- |
| `Range`, `Repeat`, `Empty<T>`, `AsEnumerable` | Produce a sequence. |
| `Where`, `Select`, `SelectMany` | Stream matching values or projections. `SelectMany` accepts one selector returning an array, list or sequence. |
| `Take`, `Skip`, `Concat`, `Distinct` | Stream a window, concatenate sources or keep first occurrences. |
| `OrderBy`, `OrderByDescending`, `Reverse` | Buffer each enumeration. Sorting is stable and computes each key once. Numeric, enum and ordinal string keys are supported. |
| `GroupBy` | Accept a key selector and optional element selector. Buffer groups in first-key order and preserve input order within each group. |
| `ToArray`, `ToList`, `ToDictionary` | Materialize immediately. The dictionary overloads take a key selector and optional value selector. Duplicate or null keys throw. |
| `Any`, `All`, `Contains`, `Count` | Quantifiers short-circuit. `Count` and `Any` accept an optional predicate. |
| `First`, `Last`, `Single` and their `OrDefault` forms | Accept an optional predicate. `SingleOrDefault` still throws for multiple results. |
| `Sum`, `Average`, `Min`, `Max` | Accept an optional selector. Integer sums use checked accumulation. Float totals use a double accumulator. String extrema skip nulls. |
| `Aggregate` | Fold with a binary function and an optional initial value. |

### Differences and limits

* A list source is copied when its cursor opens. Later enumerations see later
  mutations. An active cursor does not perform .NET list version checks.
  Vectors are read directly.
* `IEnumerable<T>` and `IEnumerator<T>` are native interfaces. The cursor
  exposes `Current()` as a method. `IGrouping<K, T>` is a concrete native class
  with a `Key` property. There is no disposal protocol, `yield return`,
  `IQueryable`, async stream or expression-tree provider.
* Ordering uses ordinal UTF-16 code unit order for strings. `string.CompareOrdinal`
  supplies the sign of the comparison. The exact magnitude can differ from
  .NET. Floating-point ordering has no special NaN comparer.
* `Distinct` and `GroupBy` use linear lookups and can take quadratic time.
  Avoid them on large high-cardinality inputs. `OrderBy` uses a stable merge sort.
* Invalid query arguments, invalid cardinality and checked total overflow
  use `InvalidOperationException`. .NET uses several exception classes.
  Predicate and selector exceptions propagate normally.
* Indexed selectors, custom comparers, `ThenBy`, joins, query continuations
  and additional overloads are outside this preview. Use `CSXX2026` diagnostics
  to identify unsupported query forms and `CSXX2025` for delegate conversions.

Run `cargo test --locked --test functional --test linq_values --test linq_collections`
in a compiler checkout for the native regression suite.
