# Contract rules, runtime proofs and native replay

Lean checks 270 named theorems about scalar contracts, closed programs,
restricted ELF images, typed views, loop bounds, vector scans, dictionary
lookup, decimal conversion, heap collection, bounded queues, integer
flags, worker startup, task handoffs, thread-local access, log partitioning
and write batches. A separate check compares nine native programs with model
predictions on 50,312 inputs in each of two configurations.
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
* [Native handle transfer](NativeTransfer.lean) models a single generation
  moving from admission to a queue, an unclaimed result or a receiver. The
  seven proofs bound successful claims and releases by one, show that collection after a claim has
  no effect and require a cleanup event from the eventual owner for exactly
  one release. The model assumes serialized events. The [C tests](../tests/native/channel_lifetime.c)
  independently inspect live handles during actual admission and collection.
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
Elan. The native checks use Python 3.9+, a fresh CSharpX compiler and Clang.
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

[FastSlice.lean](FastSlice.lean) checks the unsigned comparisons in the
[LLVM slice shortcut](../src/llvm/spans.rs). For a valid view, `guard_exact`
agrees with the signed library test for both `Slice(start)` and
`Slice(start, length)`. This includes an empty tail at the end of the
view. A rejected start cannot be rescued by a wrapped subtraction.
`fast_slice` proves the new view stays inside the original backing
allocation and that a tail ends at the original endpoint. This assumes
the emitter evaluates arguments once and uses the library on rejection.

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

An inclusive `i <= length - 1` can use the same upper test for nonnegative
lengths, including zero. `descending_guard` handles a loop starting at
`length - 1` with a signed `i >= 0` guard. It bounds every reachable
index and proves that the decrement cannot underflow.

The proofs reuse the [counting loop](Contracts.lean) and assume the
[compiler](../src/hir/bounds.rs) establishes the same stable length and
counter at every access, including through aliases and across control-flow
edges. `unstable_counterexamples` demonstrates why a counter overwrite
or backing replacement invalidates that inference. The proof does not
certify recognition of loops, GC rooting, pointer provenance, individual
LLVM instructions or atomicity of overlapping copies under interference.

### Byte scans and equality

[ByteRange.lean](ByteRange.lean) models the scalar and sixteen-lane
paths of [`scan_byte_range`](../runtime/csxx.c). For any three bytes,
`lane_iff` shows that the unsigned wrapped subtraction and comparison
detect the inclusive interval. If the low bound exceeds the high bound,
the interval crosses 255 and zero. Two successive eight-byte masks
preserve the order of the input. The least significant set bit of a
nonzero mask identifies the first matching byte. `scan_exact` reduces
any valid sequence of these blocks followed by a scalar tail to the
reference scan. `index_spec` identifies the earliest match or proves
absence. `vector_safe` includes all lanes, even those read past a match
within the last loaded vector.

For a zero-based loop comparing two byte ranges, `common_guard` proves
the signed length guard and unsigned offset guard suffice on each side.
`common_skip` justifies setting the counter to the length on a successful
full equality probe. The fallback preserves the original loop. This
assumes live, stable storage, an exact equality routine and a pure loop
with the stated shape. Pointer legality, compiler pattern recognition,
instruction selection and races with writers remain outside this model.

[ShortKey.lean](ShortKey.lean) proves that an eight-byte little-endian
load fits in 64 bits and uniquely determines all eight bytes. For equal
lengths from 8 through 16, the first and last words cover every input
byte without reading past the end. `xor_exact` covers the private C
comparison. `cache_exact` covers the length and two-word cache check.
Two counterexamples show the need for the length check and the 16-byte
upper limit. These results assume that the bytes stay fixed during the
comparison and the cache represents the stored key accurately.

### Parallel log reading

[LogRanges.lean](LogRanges.lean) models the [Local reader](../benchmarks/workload-vector/Local/Program.csxx).
`cut_first` finds the first line start at or beyond a nominal byte offset,
or the end of the file. For all file lengths, including lengths below 64,
`coverage` and `unique` assign each input byte to exactly one of 64
half-open ranges. Consecutive cuts can coincide. `carry_exact` shows
that the parsed prefix plus the bytes carried into the next read equal
the pending bytes followed by the new input. Bytes beyond that prefix
in a reused block cannot enter either result.

Each successful atomic claim extends the assigned prefix by one.
`exclusive` preserves ownership under any later claims. After a join,
only the owning worker supplies each chunk's count. `joined` sums these
private tables in the application's loop order. `reported_line` proves
that selecting the minimum reported chunk across eight readers and
counting through that chunk yields the serial first bad line, even if
later chunks were never claimed. The failing worker's own count can be
insufficient.

The model assumes an immutable file, a correct line-start predicate,
atomic serialized claims, initialized private arrays, faithful parsing
and complete reports after the join. Byte offsets and counts use natural
numbers. It does not verify the file system, native counter widths,
memory publication, parser, task progress or aggregation code.

### Dictionary bucket selection

[Dictionary.lean](Dictionary.lean) proves that the [capacity test](../stdlib/Dictionary.csxx)
recognizes exactly positive powers of two. The resulting masked index,
including the fallback to remainder for other capacities, always agrees
with the original remainder and lies within the bucket array. `hash31`
bounds truncation to a nonnegative signed integer. `find_exact` shows
that prefiltering by bucket and stored hash preserves key lookup on a
list of occupied entries, even when distinct keys have the same hash.

The string hash cache may start at zero or hold the correct deterministic
hash of immutable bytes. `cache_history` allows readers to see either
the initial empty value or a previously stored value. It covers zero
as an actual hash. These proofs assume a valid projection of chains onto
entries, correct equality, intact immutable keys and untorn reads. They
do not prove the hash algorithm, distribution, resize or deletion code,
cache initialization, GC movement or native synchronization.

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

[PackedPrefix.lean](PackedPrefix.lean) extends the proof to a word with
any suffix. Higher failure flags can be affected by a carry or borrow.
Only the first failed lane determines where the prefix ends. `count_exact`
proves this count against the longest initial sequence of ASCII digits.
For a partial prefix the implementation shifts the subtracted lanes.
`pad_bytes` and `pad_input` show that this supplies the existing decoder
with the equivalent of leading ASCII zeroes. `shift_safe` excludes a
shift by 64. `packed_prefix` proves the count and value for every word,
including zero or eight initial digits.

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

[PauseBudget.lean](PauseBudget.lean) checks the 64-bit arithmetic in
`tune_interval` and `gc_threshold` against unbounded natural numbers.
For any sequence of observations, a valid interval stays between 64 KiB
and 1 MiB. A disabled target leaves it unchanged. A high pause can only
decrease it, a pause below half the target can only increase it, and the
middle band leaves it unchanged. The next threshold adds at least the
larger of live bytes and budget, subject to saturation at `SIZE_MAX`.
It strictly exceeds live bytes when the latter are below that maximum.
This proves neither a latency bound nor a cap on total heap size.

[ArrayCache.lean](ArrayCache.lean) checks the worker cache's 112 exact
size classes for aligned total sizes from 136 through 1,024 bytes.
`same_class` excludes collisions between different admitted sizes.
`fits_exact` relates the subtraction guard to unbounded addition.
`credits_balanced` tracks local and process byte credits under successful
reservations, refunds and changes by other caches. A full trim refunds
exactly the worker's retained bytes. `tuned_valid` preserves the interval
bounds when an enabled pause target and cache limit cap the budget.
The accounting proof assumes serialized successful credit changes and
valid refunds. It excludes eligibility, object lifetime, data clearing,
lock-free implementation details and failed allocations.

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

[WorkerStart.lean](WorkerStart.lean) starts with one admitted worker.
The [scheduler](../runtime/tasks.c) reserves a slot under the lock before
trying to start another worker outside the lock. `always_valid` bounds
the sum of live workers and pending starts by the configured limit.
Every attempt is pending, successful or failed. Shutdown needs zero
outstanding jobs and no pending starts. `stale_snapshots` demonstrates
why a second producer cannot rely on the worker count alone. The model
assumes serialized changes and bounded input counts. It excludes initial
startup, blocking-collection replacements, fairness and OS behavior.

[ThreadSlots.lean](ThreadSlots.lean) reuses the collector's finite graph
traversal to model synchronous call chains. `region_exact` characterizes
the methods reachable from selected workers after excluding every
descendant of every coroutine. This excludes shared callees even after
inlining. During a synchronous segment, `reload_current` permits caching
the addresses of the GC and exception cells. `stale_reads` shows how
caching their values or retaining addresses across a migration fails.
The proof assumes complete edges, correct root selection and a stable
thread until suspension. It does not check HIR construction or LLVM.

### Write batching

[BurstGate.lean](BurstGate.lean) checks the signed thresholds and flags
in [StoreApi](../examples/StoreApi/Notes.csxx). A 1 ms request requires
the existing 2 ms rule to decline, a following append, all 16 samples,
12 to 16 warm samples and a ready count of 3 to 5. The feature must be
enabled, recent traffic must qualify and cooldown must be inactive.
`erase_waits` projects silent waits before a transaction out of a finite
writer trace. `reply_after_commit` then reuses the [receipt proof](CommitBatch.md)
to show a positive reply still has an earlier confirmed commit. This
assumes waiting has no effect on the writer's commit or reply state.
Measuring time, maintaining the sample window, peeking into a concurrent
channel and actual SQLite durability remain outside the model.

[DrainGate.lean](DrainGate.lean) checks the current signed field-count
and batch-size arithmetic. For a batch of 1 to 16 requests, the observed
prefix supplies at most enough complete triples to reach 16. Every
scheduled read has three available fields, even when the original
observation included a partial command. `same_commands` shows that
later appends preserve this prefix and remain in the unconsumed suffix.
This requires a single consumer. `wait_exact` permits the optional
delay filter only for an append outside recovery with zero to two complete
queued triples. The filter does not itself authorize a wait.
`failed_batch` reuses the receipt theorem for a batch sized by this policy.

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

[Oracle.lean](Oracle.lean), [TaskHeapOracle.lean](TaskHeapOracle.lean),
[DecimalOracle.lean](DecimalOracle.lean), [ByteRangeOracle.lean](ByteRangeOracle.lean),
[RuntimeOracle.lean](RuntimeOracle.lean) and [LogOracle.lean](LogOracle.lean)
emit an input and an expected observation per row. The
[checker](../tools/check_formal.py) sends only inputs to each executable,
then compares every observation and checks the coverage counts. It sets
`CSXX_WORKERS=4` with `CSXX_GC_STRESS=0`, then `CSXX_WORKERS=1` with
`CSXX_GC_STRESS=1`.

| Native check | Rows per run | Scope |
| --- | ---: | --- |
| [Oracle.csxx](Oracle.csxx) | 99 | Index, tail and slice checks on a nested view, including both signed extremes |
| [Oracle.csxx](Oracle.csxx) | 32 | All five-step throw patterns in an allocating worker and a coroutine, with a shared callee |
| [Oracle.csxx](Oracle.csxx) | 1,568 | All 784 pairs of valid slices on six distinct bytes, first locally and then through worker aliases |
| [Oracle.csxx](Oracle.csxx) | 1,568 | All 784 slice pairs on six array-backed `int` and six stack-backed `long` values, comparing every resulting word |
| [Oracle.csxx](Oracle.csxx) | 975 | Array equality loops, including every first mismatch and full matches for lengths 0–24 at three offsets, plus byte range scans on the same data |
| [Oracle.csxx](Oracle.csxx) | 456 | Integer and string key probes across 12 starting capacities, including bucket collisions, growth, deletions, reuse and misses |
| [Oracle.csxx](Oracle.csxx) | 1,944 | Queue operations at capacities 1, 63, 64, 65 and 129, including reuse, cancellation, completion and disposal |
| [Oracle.csxx](Oracle.csxx) | 121 | Rattle flag oracle versus wrapped results, checked exceptions and signed and unsigned comparisons |
| [StoreOracle.csxx](StoreOracle.csxx) | 2,000 | All 16 flag combinations against five values each of sample count, warm count and ready count, using the shipping BurstGate class |
| [StoreOracle.csxx](StoreOracle.csxx) | 5,104 | DrainGate take and wait decisions across 22 batch counts, 58 field counts and all four flag pairs |
| [Local](../benchmarks/workload-vector/Local/Program.csxx) | 36 | Twelve log inputs at block sizes 1, 17 and 4,096, including CRLF, missing final LF, long keys and multiple bad rows |
| [RuntimeOracle.c](RuntimeOracle.c) | 3,465 | GC tuning and saturation, including odd targets, clamp transitions and the unsigned maximum |
| [RuntimeOracle.c](RuntimeOracle.c) | 990 | Expansion decisions for every valid worker and reservation count at limits 1–8 and demand up to limit plus one |
| [RuntimeOracle.c](RuntimeOracle.c) | 256 | Reinstalling alternating job heaps on one thread with independent budgets, due flags and pending exceptions |
| [RuntimeOracle.c](RuntimeOracle.c) | 5,210 | Size classes and capacity tests for every size from 0 to 1,040 and the unsigned maximum, at five credit snapshots |
| [RuntimeOracle.c](RuntimeOracle.c) | 135 | Worker allocation intervals at five budgets, nine cache limits and three pause targets |
| [RuntimeOracle.c](RuntimeOracle.c) | 936 | First and last little-endian loads and equality on private and shared bytes, all mismatch positions and full matches at eight alignments for lengths 8–16 |
| [CollectorOracle.c](CollectorOracle.c) | 4,096 | All 512 directed graphs on three objects and all eight root sets, including self-loops |
| [TaskHeapOracle.c](TaskHeapOracle.c) | 7,680 | All 512 three-object graphs, three output modes and five ownership paths, with six snapshots per row |
| [TaskStateOracle.c](TaskStateOracle.c) | 3,217 | All legal schedules up to six events for one dependency wait or cancellable delay |
| [DecimalOracle.c](DecimalOracle.c) | 2,357 | Every byte value in each of eight positions, 64 additional carry and borrow patterns plus 49 boundary or malformed inputs across five integer types, at the end of exact-sized allocations |
| [ByteRangeOracle.c](ByteRangeOracle.c) | 8,065 | Every byte in each vector lane, every match position and misses for lengths 0–80, repeated hits and reversed ranges, including unaligned loads at the allocation boundary |

The main CSharpX runner also checks two worker handoff markers, for 6,765
lines in total. All three CSharpX executables use uncached optimized builds.
The checker inspects the main runner's generated IR for worker TLS calls
and rejects those calls inside coroutine bodies. It extracts `BurstGate`
and `DrainGate` from StoreApi into a temporary copy of the second runner.
The third executable is an isolated build of the benchmark and its library.
For each generated file the checker compares all route totals in key order
or the expected error, exit status and absence of partial output. The
17-byte block cases use the route-copy control.
The C harnesses directly
include the runtime and control the schedules themselves. The collector
case allocates an instance, a pointer vector and a strided array. It checks
the survivor mask, repeats collection with the same roots, then drops all
roots and requires an empty heap. The task harnesses replay deterministic
operation orders. They do not measure thread timing.
The decimal harness tests both whole fields and prefixes. It compares
the private and shared read paths on unchanged bytes and checks the packed
prefix count and conversion directly whenever at least eight bytes are
present. The range harness compares a private scan with a shared scalar
scan on the same bytes. The private implementation uses vectors only
on supported targets. A scalar build still checks both against the
independent Lean list search.

### Negative controls

`WorkerStart.stale_snapshots`, `ThreadSlots.stale_reads`, `ShortKey.gap`
and `LogRanges.local_count_is_insufficient` are audited counterexamples.
The following additional checks were run on isolated source copies
during 0.33 and 0.34 development. They are outside the normal suite.
To repeat a check, change only the indicated component in a disposable
copy, leaving its specification and expected rows unchanged.

| Mutation | Expected failure |
| --- | --- |
| Reject `start == Count` in the model's unsigned slice guard | The empty tail fails `guard_exact`. |
| Include coroutine descendants instead of excluding them in the computed region | `region_exact` no longer holds. |
| Shrink the budget when a pause equals its positive target | `tune_exact` fails in Lean. A native change disagrees on budget 65,537 and pause and target 1. |
| Ignore reserved slots in the limit test | `expand_exact` fails. The native check accepts a second start with one live worker, one reservation, limit 2 and demand 3. |
| Lower the warm count threshold to 11 | `admit_exact` fails. Native gate input `7 16 11 3` changes from 0 to 1. |
| Return zero on threshold overflow | The native result disagrees at 2⁶³ live bytes. |
| Restore a default budget instead of the saved job budget | The native slot replay loses the per-job interval. |
| Exclude size 1,024 from the array cache | `class_exact` fails. The native size test reports a miss instead of class 112. |
| Subtract a retained count above the limit without checking it | The native capacity guard admits a request with 129 bytes retained against a limit of 128. |
| Lower the cache budget floor to 65,535 | The native cap test returns 65,535 with budget 65,536, limit 1 and target 1. |
| Compare only the first word of a short key | The shared and private results disagree when byte 15 differs. Extending the two-word model to 17 bytes also breaks `coverage`. |
| Treat a command as two fields | `take_exact` fails. The native drain test tries to consume two commands from four fields. |
| Permit a wait with nine fields | The native wait decision changes with an append outside recovery. |
| Advance the claim counter by two | `claimed_prefix` fails. |
| Exclude the failing chunk from the line sum | A file of 130 identical valid records followed by a malformed final record reports line 127 instead of 131 on the native reader. |

### Audit

[Audit.lean](Audit.lean) rejects duplicate entries, checks that every
required result is a theorem and traverses its dependencies.
Only `propext`, `Classical.choice` and
`Quot.sound` are permitted. Unfinished proofs, extra axioms and native
evaluation axioms fail the audit. Lean warnings are errors. This policy
applies to the contract rules and runtime models here. The compiler's separately generated
[bit-vector certificates](../src/proof/lean.rs) have their own trust boundary.
The native comparisons also rely on the test harnesses, toolchains and
the connection between each model and its implementation.
