# C# 14 differential tests

Run from the repository root with Clang, Rust and a stable .NET 10 SDK on
`PATH`. Only this optional suite needs .NET. It runs independently of
`cargo test` and the native SDK build.

```sh
cargo build --locked
python3 tools/verify_compat.py
python3 tools/verify_compat.py --prefix numeric_
python3 tools/verify_compat.py --prefix checked_ --jobs 1
```

The default compiler is `target/debug/csxx`. Pass `--compiler /path/to/csxx`
to test a different build. The optional `--prefix` selects fixture names in
all three groups. An empty selection fails. Up to two fixtures run in parallel
by default. Set `--jobs 1` for serial execution. Results appear in manifest
order regardless of the number of workers.

The runner selects the newest installed stable 10.0 SDK and its newest 10.0
reference pack, prints the versions and invokes Roslyn's `csc.dll` with
`-langversion:14.0`. It uses local reference assemblies without a project
file, implicit usings or a NuGet restore.

Each fixture, profile and compiler has its own temporary working directory.
The runner writes byte-identical `Program.cs` and `Program.csxx` files and
removes the working directories after all workers finish. [cases.json](cases.json)
records inputs, outputs, exit codes and diagnostic IDs.

| Group | Coverage | Expected result |
| --- | --- | --- |
| [match](match) | Evaluation order and wrapping, CLI arguments, recursion, constrained generic dispatch and variance, generic method inference, enum constants and flags, delegate invocation lists, closures across suspension, deferred LINQ queries, grouping, joins and stable sorting, struct copies, reference parameters, virtual dispatch, interpolation, UTF-16 and embedded NUL, patterns and switch guards, conditional evaluation, nullable reference annotations, rectangular arrays, collections, JSON, worker captures, atomic updates, awaited tasks, overlapping groups, mixed task results, asynchronous text and line operations, typed runtime faults and cancellation | Roslyn matches the recorded output. Both native Debug and Release executables match Roslyn. |
| [reject](reject) | Syntax, unreachable exception handlers, switch fallthrough, skipped writes, local and `out` assignment, ambiguous calls, narrowing, overflow, invalid captures, lambda arity, nested output inference, incorrect query type arguments, writes to iteration variables and `await` in a synchronous method | Each compiler rejects the source with its recorded error ID. |
| [unsupported](unsupported) | Direct conversion of a struct to an interface value | Roslyn compiles and runs the program. `csxx check` reports the recorded error. |

The `record` fixtures check positional construction, property access, typed equality, nulls, display text, list membership and dictionary lookup. They compare hash consistency for equal records, including NaNs and signed zero. They also check `init` in ordinary classes and the evaluation order of `with` copies, including null receivers. The reject cases cover argument types, writes after construction, invalid receivers and duplicate or missing properties.

The `struct_with` fixtures cover value snapshots, shallow copies of array fields, evaluation order, failed updates and read-only library types. The `interpolation_` fixtures include UTF-16 alignment, invariant numeric grouping and rejection of nonconstant widths. Both original difference cases remain byte-for-byte fixtures in `match`. The additional cases cover floating-point rounding, integer limits, timed queue operations, cancellation and disposal. The `systems_` fixtures check constrained calls, array snapshots, `ValueTask` exception timing, cancellation, invalid writes and fault construction. The paired interface fixtures distinguish constrained dispatch from the unsupported boxing conversion.

The `deconstruct_` fixtures exercise a single evaluation, assignments, discards, custom instance methods, conversion to wider locals, closure captures and read-only loop variables. The `required_` group covers object initializers, inheritance and generic constructor constraints.

The `pair_unpack` fixtures check dictionary iteration, key/value binding, aliasing and the order of writes when acquiring an output location throws.

The `json_record_` fixtures compare generated serializers, typed nulls, property order, duplicate input validation, defaults and the static type of deserialized records.

The `numeric_` corpus contains 46 executable programs and 14 rejection
cases. It covers literal width and suffixes, signed and unsigned arithmetic,
checked and unchecked blocks and expressions, narrowing, shifts, division,
overload selection, formatting, parsing and dictionary keys.

The five additional `checked_` programs and three rejection cases exercise
exception ordering, lvalue evaluation, unchanged storage after overflow,
constant folding, conditional expressions, floating conversions and lexical
scope. Keep the rejected expression on the final line of each `numeric_` or
`checked_` rejection fixture so native tests can verify the diagnostic location.
Two `unsigned_` programs exercise aliases and task handoffs. One `readonly_`
program and three rejection cases exercise array-backed byte views, aliasing,
bounds, rejected writes, captures and field storage.

The eleven `span_` programs check byte range search (including a wrapped interval), `AsSpan`, mutable array and stack views, implicit
read-only conversion, index evaluation order, empty ranges, overlap in both
directions, short destinations, span overloads, scalar type inference and
stack locals whose last use precedes the first `await`. The fourteen rejections
cover stack returns, aliases assigned to wider scopes,
negative lengths, arrays, fields, captured and suspended views, element
mismatches and attempts to regain write access. Separate [native byte
tests](../writable_views.rs) and [scalar tests](../span31.rs) check allocation
budgets, lifetime restrictions, wide copies and worker aliases. The shared
programs initialize stack elements before reading them.

The `memory_` matches exercise slicing and bounds, overlapping copies,
overload selection, array inference, retention in fields and arrays,
pooled owners and asynchronous stream transfers with cancellation.
The rejections cover stack storage, ambiguous calls, read-only
conversion and mutation, invalid read destinations, and spans
retained across suspension. See the [native memory tests](../byte_memory.rs)
for GC pressure and the pool's disposal checks.

Roslyn compiles every fixture with `-checked-` in both Debug and Release.
Each accepted source runs in both profiles. Negative tests require the exact
recorded error ID from each compiler. Rejecting a program for an unsupported
type cannot substitute for its expected overflow or conversion diagnostic.
The [native integer tests](../integers.rs) also exercise a selection in both
profiles with GC stress on every supported host.

The oracle runs with invariant globalization for reproducible numeric
parsing and formatting across hosts. This suite does not test localized
number formats. Runtime comparisons include the exit status and both output streams as bytes.
On Windows the runner converts CRLF pairs to LF. Default inputs and standard
error are empty and the default exit code is zero. The task fixture observes
results and a caught exception without relying on scheduling order. The
cancellation fixture cancels the source before starting the delay and checks
that both the delay and a direct token check raise `OperationCanceledException`.

Add a `.csxx` file and a matching entry under its group in the manifest.
When CSharpX gains a previously unsupported feature, move its fixture into
`match` and remove its expected error ID.
