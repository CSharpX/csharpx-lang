# LLVM optimizations in 0.32

These optimizations apply to native code. They introduce no syntax or
unchecked API. Use a release build to inspect their effect.

## Counted loops

The compiler recognizes two more forms of the [scalar loop](bounds-checks.md).
The indexed variable may be an eligible scalar vector or span.

```csharp
for (int i = 0; i <= values.Length - 1; ++i) total += values[i];
for (int i = values.Length - 1; i >= 0; --i) total -= values[i];
```

The counter and collection must satisfy the same write and alias checks
as the forward loop. Each form tests the same collection it indexes.
The last valid index is at most `int.MaxValue - 1`. The empty case starts
or ends at `-1`, so even checked arithmetic is safe. A different step,
counter mutation, `ref` escape or unproved offset keeps the index check.

## Array metadata and byte comparisons

For a statically typed vector, LLVM can read its immutable length and
compute the payload from the runtime header. The C runtime asserts the
header offsets for each layout. A worker proxy resolves to its physical
storage while the original local owner remains a GC root. A method that
can suspend never carries a cached vector descriptor across an await.

* A mutable array field can change at a call. For eligible field accesses
  the compiler evaluates the receiver once per access, checks for null and
  compares the index against that array's length using an unsigned test.
  The original helper handles invalid indices. The optimization excludes
  byte and Boolean elements. Atomic loads and stores are unchanged.
* A byte rental never contributes a cached payload. In programs using the
  byte pool the compiler reads the backing array's pool state atomically
  and falls back to checked accesses for every rental. Array-to-span
  conversion in these programs also keeps the native byte lease check.
  Scalar spans retain their owner even when built from direct metadata.
* A loop such as `while (i < count && a[i] == b[start + i]) i++;`
  can skip the scalar comparisons on a full match. Both inputs must be
  stable byte vectors. The generated guard requires `i == 0`, a positive
  count, two available payloads and enough space at both offsets.
  Each offset is compared as unsigned against a nonnegative
  `length - count`, avoiding overflow in `offset + count`.
  Only private storage is eligible for `memcmp`. On success the counter
  becomes `count`. A mismatch, shared owner or failed guard executes the
  original scalar loop, preserving its first mismatch and fault order.

The [loop model](../formal/ScalarSpan.lean) covers the arithmetic behind
the two guards. The [byte model](../formal/ByteRange.lean) covers the
comparison shortcut assuming valid inputs and a correct equality probe.
They rely on correct slot classification, object layout and ownership.
They do not verify the Rust compiler or LLVM implementation.

## Inlining and thread-local state

The compiler requests inlining of selected dictionary lookups, span
slice guards, `Utf8Parser.TryParse` wrappers and small integer-returning scanners. A scanner must have
an indexed vector or span parameter, at most six parameters, sixteen
slots and 128 expressions. User calls (other than inline span `Slice`
helpers, `Utf8Parser.TryParse` and `System.*Exception` constructors) and explicit stack allocation
disqualify it. Coroutine boundaries, polling methods and extracted stack
frames remain outside this policy. LLVM still applies its usual heuristics
to other functions.

When the entry point cannot suspend and no method spawns a task,
LLVM can reuse the addresses of the current thread's GC and exception
cells. Each check reads the cell value. A task-enabled binary with
synchronous stream calls can qualify. Programs that can move execution
between workers still resolve thread-local storage at each check.

## Verification

```sh
cargo test --locked --test codegen32 --test bounds31 --test span31
```

The [integration tests](../tests/codegen32.rs) run control and optimized
builds with GC stress, compare program output and check the generated IR.
Both switches below invalidate cached compiler output.

| Setting | Effect |
| --- | --- |
| `CSXX_ARRAY_BOUNDS=0` | Disables slot analysis, counted-loop elision, direct array metadata, byte-loop shortcuts and scanner selection. |
| `CSXX_INLINE=0` | Disables the explicit inline requests and reuse of thread-local addresses. LLVM may still inline functions. |
