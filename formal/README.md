# Contract rules, runtime proofs and native replay

Lean checks 158 named theorems about scalar contracts, closed programs,
restricted ELF images, typed views, loop bounds, decimal conversion, heap
collection, bounded queues, integer flags, task handoffs and write batches.
A separate check compares five native programs with model predictions on
22,579 inputs in each of two configurations.
The proofs apply under each model's assumptions. Native comparisons cover
finite samples.

## Rattle components

[Four unmodified upstream modules and adapted excerpts](third_party/rattle/README.md)
are part of this check. The compiler retains its native LLVM pipeline.
[Contract verification](../docs/proofs.md) works without a Rattle checkout.

* [StoreApi](CommitBatch.md) uses Rattle's labelled transition systems and
  finite-run theorems. Every modeled successful reply has a matching earlier
  confirmed commit. Ambiguous failures may have persisted, but their replies
  must be negative.
* [Task publication](RattleWords.md) uses the word machine and its FIFO
  proofs. It includes a concrete stale read when the store order is reversed.
* [Task registration](TaskState.md) and [task heap adoption](TaskHeap.md)
  use the finite-run theorems to connect replayable steps to reachable states.
* [Integer flags](RattleScalar.md) relate Rattle's scalar operations to
  widened arithmetic and signed and unsigned comparisons at arbitrary widths.
* [Closed programs](../docs/closed-programs.md) use Rattle's fixed-width
  word operations and an adapted ELF layout.

## Run the checks

Use the [official Lean 4.24.0 release](https://github.com/leanprover/lean4/releases/tag/v4.24.0)
at commit `797c613eb9b6d4ec95db23e3e00af9ac6657f24b`. Only the bundled Lean and
Std libraries are needed. The [toolchain pin](lean-toolchain) also works with
Elan. The native checks use Python 3, a fresh CSharpX compiler and Clang.
From the repository root, run the following commands.

```sh
cargo build --locked
python3 -B tools/check_formal.py --compiler target/debug/csxx
```

Use `--lean /path/to/bin/lean` for a local extraction. If only Lean is available,
`python3 -B tools/check_formal.py --lean-only` checks the models and generates
the oracle rows, skipping native replay. Lean runs in a fresh temporary
directory on every invocation. No proof tools are linked into CSharpX programs.

For an isolated Linux x86-64 installation with GNU tar and zstd, the release
archive can be checked and extracted into the ignored build directory.

```sh
mkdir -p target
archive=target/lean-4.24.0-linux.tar.zst
curl -fL "https://github.com/leanprover/lean4/releases/download/v4.24.0/lean-4.24.0-linux.tar.zst" -o "$archive"
echo "b14f5e5159219dd1a1956c3b806813319f5e94ccd5bdfd56f54520609a5bb5ec  $archive" | sha256sum -c -
tar --zstd -xf "$archive" -C target
python3 -B tools/check_formal.py --lean target/lean-4.24.0-linux/bin/lean --compiler target/debug/csxx
```

## What is proved

### Closed scalar programs and exit status

[Program.lean](Program.lean) evaluates a typed closed program with bounded
fuel. Successful evaluation entails the checked call contracts and entry
postconditions. [Elf.lean](Elf.lean) models a specific ELF layout and
a small x86-64 decoder for exit-only programs. Given successful program
evaluation and agreement with the decoded file, `sound` establishes agreement
for arbitrary initial values of the two modeled registers. `exit_status`
relates the low eight bits of the exit result to the entry value.

These are conditional theorems about the [closed profile](../docs/closed-programs.md).
The model does not cover general LLVM optimization, arbitrary ELF files or
the operating system loader.

### Scalar verification conditions

[Contracts.lean](Contracts.lean) proves the reasoning rule used by
[`Engine::induction`](../src/proof/engine.rs) for a single `while` loop
or a `for` loop with its update appended to the body. Evaluations are
partial functions. A fault or missing return produces `none`. `Prefix`
and `Run` describe successful transitions without assuming any contracts.
The separate `branch` and `sequence` rules establish total correctness
for guarded choices and consecutive partial computations.

| Compiler operation | Semantic obligation in `Conditions` |
| --- | --- |
| Enter the loop on `s.pc` | `initial` proves the prefix yields a state satisfying the invariant. |
| Keep parameters and forget initialized mutable slots | `invSafe` quantifies every head state for the fixed input and path. |
| Evaluate the test under `s.pc && invariant` | `guard` requires a Boolean result for every such head. |
| Take the true arm | `before` requires a defined rank and a nonnegative signed value. `body` covers body and update safety. |
| Reach the back edge | `preserve` reestablishes the invariant. `decrease` requires a defined successor rank and a strict signed or unsigned comparison. |
| Take the false arm | `exit` combines suffix safety, return coverage and successful postcondition evaluation. |

The parameter type `P` holds the original inputs and any values fixed at
entry. The state type `S` holds the mutable head slots. The same `p` is
used on every iteration. `order_exact` embeds the bit-vector comparison in
the natural numbers by subtracting the minimum signed value. A negative
successor on the last iteration is permitted. A head that exits immediately
need not evaluate its rank.

`prefix_safe` proves that every reachable head retains the invariant and
that each step consumes at least one unit of the initial rank in that order.
`complete_prefix` extends any such prefix to a successful exit. For a
`w`-bit rank, `total_correct` gives a run of fewer than `2^w` iterations
and a return satisfying the postcondition. `deterministic` makes the exit
state and iteration count unique.

An independent instance models [`Slots.Count`](../examples/VerifiedArithmetic/Program.csxx)
with signed 32-bit words, checked increment and ordinary rank subtraction.
`count_conditions` discharges all premises. `count_returns_bound` proves
that every nonnegative bound, including zero and `Int32.MaxValue`, yields
that exact final count in that many iterations.

These proofs establish the rule under its semantic premises. The compiler
still has to select the right slots, evaluate expressions with the correct
semantics and generate every guarded verification condition. The Lean
instance is handwritten. It does not extract or translate the CSharpX file.
The compiler also checks that the input domain is nonempty. That check is
separate from the conditional theorem. Generated evidence checks individual
obligations, and LLVM equivalence checking is limited to acyclic methods.

### Byte views and overlapping copies

[ByteView.lean](ByteView.lean) models the signed 32-bit checks in
[`ByteViewOps.Range`](../stdlib/ReadOnlySpan.csxx) and unsigned LLVM comparisons
in [`span_slot` and `copy_view`](../src/llvm/spans.rs). An initially valid
view has a nonnegative start and count whose mathematical sum does not exceed
the backing length. `fits_iff` covers rejection and acceptance, including an
empty tail. `slice_safe` preserves the backing identities and prevents signed
start overflow. `index_safe` and `copy_addresses` cover absolute offsets and
the descending loop index.

For one stable backing store, `move_exact` proves by induction that the
directional byte loop in [`csxx_span_move`](../runtime/csxx.c) gives the
same result as reading the complete original source before writing.
`view_copy_spec` connects that result to the unsigned capacity check. A short
destination leaves every byte unchanged. Success changes only the destination
prefix and each copied byte equals the corresponding pre-copy source byte.

Storage must remain live and no other writer may interfere. Relaxed atomic
loads and stores on shared arrays do not make a whole copy atomic. Pointer
provenance, lifetime analysis, native `memmove` and LLVM lowering remain
outside the model.

### Scalar spans and elided bounds checks

[ScalarSpan.lean](ScalarSpan.lean) uses the element counts in the same
`View` structure. On a 64-bit target zero-extending a nonnegative
`Int32` count before multiplying by the element width gives the exact
byte count. This covers widths 1, 4 and 8, including the largest possible
view. `element_address` includes the last byte of each element. `copy_spec`
checks capacity in elements and proves snapshot and frame properties
in bytes for two views of a stable payload. `reverse_slot` accounts for
the order of subtraction in the shared whole-word loop.

For a zero-based counter with a strict upper test and a unit step,
`loop_guard` proves that every reachable iteration satisfies the unsigned
index test and that the next index cannot wrap. `span_loop` then bounds
each byte of the indexed element. `fast_path` proves the descriptor test
equivalent to testing availability alone in this loop. With an invalid
descriptor, both expressions still select the original checked operation.
For other indices, `descriptor_guard` requires a nonnegative in-range index
as well as availability.

The proofs reuse the [counting loop](Contracts.lean) and assume the
[compiler](../src/hir/bounds.rs) establishes the same stable length and
counter at every access, including through aliases and across control-flow
edges. `unstable_counterexamples` demonstrates why a counter overwrite
or backing replacement invalidates that inference. The proof does not
certify recognition of loops, GC rooting, pointer provenance, individual
LLVM instructions or atomicity of overlapping copies under interference.

### Decimal parsing and packed digits

[Decimal.lean](Decimal.lean) proves the unsigned digit test, the quotient
and remainder guard against overflow, and the exact result of the checked
64-bit accumulator against an unbounded decimal fold. Nine digits fit in
a signed 32-bit result. `final_limit` accounts for a narrower magnitude
limit after accumulation. `signed_result` covers the extra negative
magnitude, including `long.MinValue`. `scan_eq_copy` proves a count-bounded
scan of a byte range gives the same magnitude as parsing its copied digit
prefix. Changing bytes outside the range leaves the result unchanged.

[Packed.lean](Packed.lean) models the 64-bit operations in
[`eight_digits`](../runtime/csxx.c) adapted from
[Rust 1.97.1](../runtime/third_party/rust/README.md). `packed_correct`
proves for **every** word that the guard accepts exactly eight ASCII
digits in little-endian byte order. A valid low byte produces neither
a carry nor a borrow into the next test. On success, the wrapped
multiply-adds yield the exact decimal value below 100,000,000.
`packed_continuation` proves agreement with scalar accumulation when
more digits follow, including overflow in the remainder.

These arithmetic theorems assume the correct byte range, byte order,
sign and target limits. The scan concerns the digit portion after
sign handling. The native oracle also tests whitespace, sign recognition,
prefix length, zeroed outputs, overflow and malformed suffix precedence.
These lexical and ABI details, the compiled C implementation, unaligned
loads, and concurrent mutation remain outside the proof.

### Heap-local mark and sweep

[Collector.lean](Collector.lean) models [`mark`, `mark_fields` and
`collect_heap`](../runtime/csxx.c) at a safepoint. The heap is a finite graph.
Roots include the pending exception and all frame slots. Null pointers and
immortal literals are omitted. Each root and outgoing managed edge must
belong to the same graph. The model skips scanning leaves whose child lists
are empty, including scans that would only observe null slots.

A new mark removes at least one unmarked object and pushes at most one
pending entry. Each worklist pop therefore strictly decreases the sum of
unmarked objects and pending entries. `drain_ok` proves that the heap size
bounds the number of pops even with cycles or duplicate roots. `trace_exact`
and `sweep_exact` prove both directions of reachability. `retained_valid`
proves that no retained edge points at a swept object. `sweep_idempotent`
covers a fresh collection with unchanged roots and edges. `no_roots` covers
releasing all roots, even in a cyclic graph.

These results assume an accurate, stable graph and initially clear marks.
Producing root maps and layouts, reference counting shared storage,
reclamation side effects and allocator reuse require separate checks.

### Task ownership and resumption

[TaskHeap.lean](TaskHeap.lean) applies the collector model to the objects
of one task. It tracks private, published, adopted and abandoned results,
including a pending exception that supersedes a returned reference.
The [handoff proof](TaskHeap.md) covers exclusive ownership and retention
of reachable children. A counterexample shows why adopting only the root
would lose a child.

[TaskState.lean](TaskState.lean) follows a suspended worker between yield,
registration, notification and dispatch. Its [scheduler proof](TaskState.md)
bounds wakeups and callbacks by one and covers both orders of publication
and registration. It also distinguishes cancellation before and after a
resumed worker samples its token. These results assume serialized scheduler
operations and a single owner. They do not guarantee scheduling fairness.

### Bounded queues

[Fifo.lean](Fifo.lean) follows the lock-serialized operations of
[`BlockingCollection<T>`](../stdlib/BlockingCollection.csxx) in
[queue.c](../runtime/queue.c). Capacity is a fixed positive signed 32-bit
value in the native API. Lengths and indices in the model use natural numbers.
Cancellation is the token state observed at the operation's decision point.
Parking reserves no slot. A retry sees the current state.

For every finite trace and thus every prefix, `trace_valid` preserves the
capacity bound and emptiness after disposal. `trace_fifo` equates the initial
contents followed by all accepted items with all removed items followed by
the final contents, in order. Disposal records its discarded suffix as a
logical event. Canceled calls preserve state. Completion forbids later adds
and allows the remaining items to drain. `block_append` and `block_take`
separately establish the correspondence between a 64-slot ring and a list,
including wraparound and the empty block reset.

The model assumes serialization by the queue lock and successful allocation.
It does not establish the implementation's locking discipline, fairness,
wakeup or shutdown behavior, linked block ownership, or channel semantics.

## Native evidence and trust boundary

[Oracle.lean](Oracle.lean), [TaskHeapOracle.lean](TaskHeapOracle.lean)
and [DecimalOracle.lean](DecimalOracle.lean)
emit an input and an expected observation per row. The
[checker](../tools/check_formal.py) sends only inputs to each executable,
then compares every observation and checks the coverage counts. It sets
`CSXX_WORKERS=4` with `CSXX_GC_STRESS=0`, then `CSXX_WORKERS=1` with
`CSXX_GC_STRESS=1`.

| Native check | Rows per run | Scope |
| --- | ---: | --- |
| [Oracle.csxx](Oracle.csxx) | 90 | Index and slice checks on a nested view, including both signed extremes |
| [Oracle.csxx](Oracle.csxx) | 1,568 | All 784 pairs of valid slices on six distinct bytes, first locally and then through worker aliases |
| [Oracle.csxx](Oracle.csxx) | 1,568 | All 784 slice pairs on six array-backed `int` and six stack-backed `long` values, comparing every resulting word |
| [Oracle.csxx](Oracle.csxx) | 1,944 | Queue operations at capacities 1, 63, 64, 65 and 129, including reuse, cancellation, completion and disposal |
| [Oracle.csxx](Oracle.csxx) | 121 | Rattle flag oracle versus wrapped results, checked exceptions and signed and unsigned comparisons |
| [CollectorOracle.c](CollectorOracle.c) | 4,096 | All 512 directed graphs on three objects and all eight root sets, including self-loops |
| [TaskHeapOracle.c](TaskHeapOracle.c) | 7,680 | All 512 three-object graphs, three output modes and five ownership paths, with six snapshots per row |
| [TaskStateOracle.c](TaskStateOracle.c) | 3,217 | All legal schedules up to six events for one dependency wait or cancellable delay |
| [DecimalOracle.c](DecimalOracle.c) | 2,293 | Every byte value in each of eight positions plus 49 boundary or malformed inputs across five integer types, at the end of exact-sized allocations |

The CSharpX runner also checks two worker handoff markers, for 5,293 lines
in total. It uses an uncached optimized build. The C harnesses directly
include the runtime and control the schedules themselves. The collector
case allocates an instance, a pointer vector and a strided array. It checks
the survivor mask, repeats collection with the same roots, then drops all
roots and requires an empty heap. The task harnesses replay deterministic
operation orders. They do not measure thread timing.
The decimal harness tests both whole fields and prefixes. It compares
the private and shared read paths on unchanged bytes and checks the packed
conversion directly whenever at least eight bytes are present.

[Audit.lean](Audit.lean) rejects duplicate entries, checks that every
required result is a theorem and traverses its dependencies.
Only `propext`, `Classical.choice` and
`Quot.sound` are permitted. Unfinished proofs, extra axioms and native
evaluation axioms fail the audit. Lean warnings are errors. This policy
applies to the contract rules and runtime models here. The compiler's separately generated
[bit-vector certificates](../src/proof/lean.rs) have their own trust boundary.
The native comparisons also rely on the test harnesses, toolchains and
the connection between each model and its implementation.
