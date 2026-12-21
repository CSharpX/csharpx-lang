# Native code generation in 0.33

The compiler extends the [0.32 optimizations](codegen32.md) to synchronous
workers and checked scalar span slices. Both changes use the existing
exception and GC conventions.

## Thread-local state in a worker

Resolving a thread-local address can require a platform runtime call. In
a synchronous worker that parses many records, LLVM can reuse the address
of the current thread's GC request flag and pending exception cell. The
generated checks still read the cells. A native call, collection or nested
job can change their contents.

The [effects analysis](../src/llvm/gc.rs) records direct calls and task
launches separately. Evaluating arguments belongs to the caller. A
launched body starts a new call chain. Two reachability searches select
the eligible functions.

1. Start with non-suspending workers that can reach a collection poll.
   Follow all direct calls, including constructors, indexers and calls
   inside exception handlers.
2. Exclude every suspending function and all its direct and transitive
   callees. This includes helpers also used by a synchronous worker.
   LLVM could inline such a helper into a coroutine that later resumes on
   another thread.

The existing single-thread optimization still applies when the entry
point cannot suspend and the program launches no tasks. Poll placement,
root frames and exception propagation are unchanged.

The same pass records whether a spawned function receives an array. A
program whose workers cannot receive arrays can compute the address of
an array's payload directly, even in the task-enabled layout. If an
array can cross the boundary, generated code still resolves a possible
proxy and uses atomic loads and stores on shared scalars. These checks
are independent of thread-local address reuse. Native stream transfers may use
internal proxies, but they never return them to generated code. Programs
without worker array parameters or asynchronous stream transfers also keep
plain byte and reference accesses when using synchronous streams. Byte pool
checks and the original GC owner are preserved.

## Checked span slices

For the reserved `Slice(start)` and `Slice(start, length)` operations,
[LLVM lowering](../src/llvm/spans.rs) evaluates the receiver and arguments
once, in order. It compares `start` against the view's count as unsigned
32-bit integers. If a length was supplied it must also fit in the
remaining count, using another unsigned comparison. These tests reject
negative inputs and allow an empty slice at the end.

On success the compiler constructs the new view in the caller. It adds
`start` to the existing offset in elements and updates the count while
preserving the owner and native address. A rejected range executes the
original [standard library helper](../stdlib/ReadOnlySpan.csxx) with
the already computed operands. This keeps exception creation out of the
usual path and preserves its type and message. User methods that happen
to be named `Slice` use ordinary calls.

## Checks and scope

```sh
cargo test --locked --test codegen33 --test codegen32 --test bounds31 --test writable_views
```

The [differential tests](../tests/codegen33.rs) compare release builds
under GC stress and inspect the LLVM IR. The `CSXX_INLINE=0` control
disables explicit inlining, the slice shortcut and thread-local address
reuse. The `CSXX_ARRAY_BOUNDS=0` control disables direct array metadata
and the slice shortcut. Both switches participate in the cache key.

The [thread model](../formal/ThreadSlots.lean) proves the exclusion
property and the validity of reloading a cell through a stable address.
The [slice model](../formal/FastSlice.lean) proves guard equivalence and
preservation of valid views. These results assume a complete direct call
graph, a conservative exclusion set, stable worker identity between
suspensions and valid input descriptors. They do not certify LLVM, the
native scheduler or the compiler's extraction of those inputs.
