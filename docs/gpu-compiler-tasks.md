# CSharpX compiler tasks and acceptance tests

Start here on `experiment/csxx-cuda-ascend`. The [implementation notes](gpu-compiler-next.md) and [design guide](gpu-compiler.md)
include changes already in this branch. Types or functions marked *proposed* are design suggestions.
Probe counts cover compiler checks. Run hardware tests separately.

The [Ascend 801 inventory](gpu-ascend-unsupported.md) distinguishes platform contracts, hardware requirements and missing
implementations. Host doubles cover 19 direct returns and two unconditional wrappers. Other calls
can fail conditionally.

## Current priorities

| Order | Area | Deliverable | Acceptance criteria |
|---|---|---|---|
| 1 | Host integration | Port the experimental `object` implementation, then review identity and GC descriptors. | Match Roslyn on the section 3 example, three positive cases and four negative cases. |
| 2 | Device compiler | Tile reductions, matrix layouts and AIV live ranges. | Explain each generated plan, eliminate intermediate transfers and retain explicit alias and rounding constraints. |
| 3 | Device runtime and hardware | Define FP64 and cross-grid atomic capabilities. | Diagnose unsupported targets. Record actual execution and error on each device. |

NVIDIA, Ascend SIMT, A2 and A3 each pass 65/65 current probes, including all host probes such as
`boxed_equals`. On Ascend, `gpu_double` uses CSharpX software double precision. On A2/A3,
`gpu_address` uses a single-word atomic write. These probes cover semantic checking and code generation.
See the [declaration inventory](gpu-api.md) for API coverage and the [tile-rs comparison](gpu-tile-rs.md) for examples.

```sh
cargo build --locked --offline
for target in nvidia ascend ascend-a2 ascend-a3
do
  python3 tools/probe_gpu_compiler.py target/debug/csxx --backend "$target" --json > "target/probe-$target.json"
done
python3 - <<'PY'
import json, pathlib
for target in ('nvidia','ascend','ascend-a2','ascend-a3'):
    rows = json.loads(pathlib.Path(f'target/probe-{target}.json').read_text())
    print(target, sum(x['ok'] for x in rows), len(rows))
    for x in rows:
        if not x['ok']:
            print(x['case'], x['source'].strip(), x['diagnostic'])
PY
```

The [probe script](../tools/probe_gpu_compiler.py) contains the sources. Save each program below in its own `.csxx` file and
run `target/debug/csxx run <file> --release`. Add successful and exceptional paths to regressions.
All three complete examples compiled and ran with Roslyn 5.9 on .NET 10. Comments show the reference
outputs. The static multidimensional array example also passed with the current CSharpX compiler.

## 1 Array type erasure and checked casts

```csharp
using System;
float[,] source = new float[2, 3];
Array erased = source;
((float[,])erased)[1, 2] = 17;
Console.WriteLine(source[1, 2]);                  // 17
Console.WriteLine(erased.Rank + erased.Length);  // 8
try { int[,] bad = (int[,])erased; throw new Exception(); }
catch (InvalidCastException) { }
Array empty = null;
Console.WriteLine((float[,])empty == null);       // True
```

The branch implements these reference semantics. Port the following pieces together.

1. In [ast.rs](../src/ast.rs) add `Type::ArrayBase`. In [namespaces.rs](../src/namespaces.rs) distinguish `System.Array` in a type
   position from static generic calls. Allow both `Array.Empty<byte>()` and `Array a = values;`.
   Use the same implicit reference conversion in assignments, arguments, returns, generics,
   equality and conditional expressions.
2. [interfaces.rs](../src/sema/interfaces.rs) inserts `EraseArray` without changing identity. [com.rs](../src/sema/com.rs) emits explicit cast
   and `as` branches. Null always passes. A rank or element mismatch yields null for `as` and
   `InvalidCastException` for explicit casts. Bind a pattern variable only on success.
3. [LLVM](../src/llvm/library.rs) assigns each closed element type a nonzero, program-local `array_element_tag`.
   The lower 31 bits identify CLI array conversion groups. The high bit distinguishes primitive
   integers within a group. `is` and `as` compare groups. Tensor inputs compare the full tag to
   distinguish `sbyte` from `byte`. Bool, Char, enums and nominal structs remain distinct.
   Equal width or GC layout cannot prove type identity. Never pass tags between independently
   compiled modules or processes.
4. [csxx.c](../runtime/csxx.c) splits the old 64-bit element stride into an unsigned 32-bit stride and a 32-bit
   type tag. Preserve the layout pointer, task proxy and data offset. Widths beyond UInt32 cannot
   be represented. Register the underlying storage atomically on first erasure and check later
   registrations against it. On access check rank before tag. Workers must resolve proxies to
   the same storage. Reference array covariance would require checks on each write.
5. Run `erased_arrays` in [choices.rs](../tests/choices.rs). Three programs shared with Roslyn cover references, type
   guards, nulls, closed generics, dynamic shapes and strings under GC stress. Additional tests
   cover nominally distinct structs with equal layouts, jagged versus rectangular arrays and
   arrays returned by string splitting.

### 1.1 Diagnosing a method that hides an enclosing field

`torch.Tensor.bfloat16()` hides `torch.bfloat16`. Inside `Tensor`, Roslyn 5.9 binds
`type == bfloat16` to the method group and reports CS0019. Write `type == torch.bfloat16`.
The previous CSXX2005 misleadingly suggested declaring a local.

In [name checking](../src/sema/objects.rs), `Checker::variable` preserves precedence for constants, locals and fields.
After accounting for shadowing, use `has_method` to reuse inheritance and accessibility checks.
A method group in a value expression now reports CSXX2025 and suggests invocation, a delegate
target or explicit qualification. Never implicitly select an enclosing constant. Try a
target-typed conversion first for delegates. Unknown names retain CSXX2005. Reproduce the
[negative and qualified cases](../tests/using_static.rs) with `cargo test --test using_static -- nested_method_group`.

Bare [assignment targets](../src/sema/aggregates.rs) use `named_binding` with `require_storage = true`. In
`(_, var b) = new R(1, 2)` an accessible `void _()` prevents `_` from acting as a discard.
Like `Apply = 3` bound to `void Apply()`, it has no writable storage. Roslyn 5.9 reports CS1656.
CSharpX retains CSXX2005 for assignment but identifies the method group as unwritable. A
local in `int Apply = 1; Apply = 3;` must still win. Preserve setter and delegate precedence.
Run `cargo test --test objects --test using_static -- underscore_lookup nested_method_group method_group_as_assignment`.

## 2 Rectangular arrays and TensorAccessor

```csharp
using System;
float[,,] empty = new float[2, 0, 4];
Console.WriteLine(empty.GetLength(2));  // 4
int[,,] a = new int[2, 3, 4];
a[1, 2, 3] = 23;
Console.WriteLine(a[1, 2, 3]);          // 23
try { a[0, 3, 0] = 7; throw new Exception(); }
catch (IndexOutOfRangeException) { }
```

- [parser/aggregates.rs](../src/parser/aggregates.rs) handles explicitly typed rectangular arrays of rank 2 through 32.
  `Type::Matrix(element, rank)` carries rank into specialization, inference and overload resolution.
  `NewMatrix` stores dimension expressions in source order. `Cell` stores every coordinate.
  Mixed jagged and rectangular rank declarations remain unsupported.
- [sema.rs](../src/sema.rs) checks each extent and subscript through `array_operand`. Simple assignment evaluates
  the receiver and coordinates, then the right operand, then checks the address. Compound assignment
  reads the old value before evaluating the right operand. Evaluate coordinates once for `ref`,
  increment and compound assignment.
- In [runtime/csxx.c](../runtime/csxx.c), `csxx_rectangular` rejects all negative dimensions before handling an
  empty axis. For nonempty arrays it checks division bounds before each multiplication. The length
  vector for ranks 3 through 32 follows the elements, preserving existing vector and matrix headers.
  Use `memcpy` for unaligned lengths after odd byte counts. Workers resolve proxies via `array_storage`.
  `csxx_at_rank` checks each axis before computing a row-major offset.
- In [LLVM](../src/llvm.rs), `dimension_vector` allocates fixed-length i32 coordinates in the entry block for
  loop reuse. Rank two retains `csxx_matrix` and `csxx_at2`. [choices.rs](../tests/choices.rs) covers empty axes,
  overflow, rank 32, GC, sharing, evaluation order and [the Roslyn fixture](../tests/compatibility/match/rectangular_ranks.csxx). Large signed
  indices must fail before a write can discard the high 32 bits.
- [ArrayOps.csxx](../stdlib/ArrayOps.csxx) specializes `Array.CreateInstance(typeof(T), lengths)` on the known element
  type. Lengths may be a runtime Int32 array. `Intrinsic.RectangularCopy` carries static stride,
  GC layout and element tag. Dynamic rank must be 1 through 32. Dynamic `System.Type`, nonzero
  lower bounds and reference array covariance are unsupported.
- [TensorAccessor.csxx](../libraries/TorchSharp/TensorAccessor.csxx) reads offset and strided tensors into `T[]` in logical order.
  `Array.CopyToShape` checks the element count and copies into an independent array of the requested
  rank. Scalars and vectors return the first copy. A fused pack and copy must preserve storage
  isolation and avoid a second download.

The [upstream TensorAccessor](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Utils/TensorAccessor.cs#L59) returns a one-element `T[]` for a scalar and preserves the lengths
of all other inputs.

### 2.1 Zero-copy rectangular views

The internal `Array.TryGetFlatView<T>` accepts primitive numeric types, booleans and reference-free
structs that pass section 3.3's layout checks. Return a matching vector unchanged. Other ranks
allocate a vector header sharing the original storage. Reference identity is independent of
ownership of the bytes. On 64-bit targets only the intrinsic or a task proxy requires the 80-byte
header with `storage` and `owners`. Review local vector and field fast paths in [bounds.rs](../src/llvm/bounds.rs).
Resolve the real data pointer first. A local view alone should not impose atomic operations on
every scalar read or write.

`Length` and `GetLength` remain Int32. `LongLength` and `GetLongLength` widen checked sizes to Int64.
After receiver and axis validation, `GetLowerBound` returns zero and `GetUpperBound` returns the
axis length minus one. Compare [arraybounds.csxx](../tests/compatibility/match/arraybounds.csxx) and run `erased_array` in [choices.rs](../tests/choices.rs)
with `CSXX_GC_STRESS=1`. Reference array covariance remains a separate open task.

## 3 Object and boxing

```csharp
using System;
object x = new Box();
Console.WriteLine(x.Equals(new Box()));        // True
Console.WriteLine(x.GetHashCode());            // 1
object y = 17;
Console.WriteLine(y is int);                   // True
Console.WriteLine(y is long);                  // False
int? empty = null;
object z = empty;
Console.WriteLine(z == null);                  // True
sealed class Box {
    public override bool Equals(object other) => other is Box;
    public override int GetHashCode() => 1;
}
```

This program runs on the experimental branch. Review these dependencies in order when porting it
to the host compiler.

1. [parser.rs](../src/parser.rs) binds `object` to `System.Object`. Let [stdlib.rs](../src/stdlib.rs) load [Object.csxx](../stdlib/Object.csxx) on demand.
   [hierarchy.rs](../src/sema/hierarchy.rs) attaches the root only to managed classes without an explicit base. Skip
   interfaces, static types, COM and compiler-internal types. The root adds no fields or
   construction steps. `override` reuses a virtual slot while `new` dispatches independently.
2. [interfaces.rs](../src/sema/interfaces.rs) retains the original pointer for managed references. Register array tags on
   upcasts. Strings and arrays lack ordinary instance layouts, so the [runtime](../runtime/csxx.c) function
   `csxx_object_tag` checks GC object kind first. Null uses 0, strings use -1, arrays use -2
   and value types use the remaining negative tags. Tags are local to the program. Preserve
   the pointer when dispatching through root slots and compare exact tags for unboxing.
3. [boxing.rs](../src/sema/boxing.rs) handles `is`, `as`, checked unboxing, patterns and nullable values.
   [objects.rs](../src/llvm/objects.rs) uses `stride` and `reference_layout` for allocations with reference descriptors.
   Empty `Nullable<T>` boxes to null. Otherwise copy T. `(long)(object)17` throws
   `InvalidCastException` and unboxing null to int throws `NullReferenceException`.
   Record `BoxValue` allocation and `UnboxValue` exceptions in [gc.rs](../src/llvm/gc.rs). Reject `Span<T>`,
   ref structs, raw pointers and exclusively owned native buffers. The GC must trace references
   inside structs.
4. Run `boxing::lower` after restoring cached functions and before record equality lowering.
   Generate default comparisons, hashes and text conversions for closed types used in this
   compilation. Keep program-local tags out of persistent caches. `Dictionary<object,T>`,
   `List<object>` and `HashSet<object>` must use virtual calls on the root type so two separately
   boxed values of 17 compare as one key. Eliminate allocation only after proving no escape,
   no observable identity and a unique virtual target.
5. [`TensorAccessor<T>`](../libraries/TorchSharp/TensorAccessor.csxx) uses the same logical order for typed comparisons and `Equals(object)`.
   Equal accessors with different strides share a content hash. Upstream calls the base hash
   method. This implementation keeps the content hash. Never mutate the underlying tensor
   while its accessor is a dictionary key. See [TorchData.csxx](../tests/gpu/TorchData.csxx). The current scope excludes
   exact CLR numeric hash bits, arbitrary custom struct virtuals, COM erasure and async Task erasure.

```sh
cargo test --locked --offline --test choices -- boxed_
python3 tools/verify_compat.py --compiler target/debug/csxx --prefix boxed_
cargo test --locked --offline --test memory --test objects --test object_gc --test collection_gc --test exception_gc --test generics
cargo test --locked --offline --test torchsharp -- tensor_accessors
```

### 3.1 Host language requirements for matrix APIs

Three cases in [probe_gpu_compiler.py](../tools/probe_gpu_compiler.py) produced 6, 8 and 49 respectively on .NET 10 and
Roslyn 5.9. All three now pass.

- `ilist_interface` requires [interface indexer parsing](../src/parser/declarations.rs), [inherited lookup](../src/sema/indexers.rs) and
  [interface declarations](../stdlib/ListInterfaces.csxx) before [collection argument conversions](../src/functional/arguments.rs) and [type projection](../src/functional/types.rs).
  The [interface](../tests/compatibility/match/interface_index.csxx) and [collection](../tests/compatibility/match/list_interfaces.csxx) tests check inheritance and overload selection.
  [Tensor tests](../tests/gpu/TorchListInputs.csxx) cover matrix chains and backward. An array view shares content but has
  its own reference identity.
- `wide_array` requires `array_operand`, `array` and `index` from [aggregates.rs](../src/sema/aggregates.rs) and the
  `NewMatrix` and `Cell` branches from [sema.rs](../src/sema.rs). Change only array extents and subscripts.
  Strings, spans and custom indexers retain their signatures. The [comparison program](../tests/compatibility/match/wide_array.csxx) checks
  implicit conversions, compound assignment, exceptions and evaluation order. The total element
  count remains bounded by Int32. See [P0.83](gpu-compiler-next.md#p083-wide-array-dimensions-and-indices) for oversized rectangular subscripts.
- `outer_method_group` requires both `lexical_methods` and `static_value_owner` from [namespaces.rs](../src/namespaces.rs).
  Resolve lexical qualification in `static_value` before method group inference and delegate
  conversion. [Positive cases](../tests/compatibility/match/outer_method_group.csxx) cover overloads, inheritance, hiding, delegate equality and
  generic capture. The [negative case](../tests/compatibility/reject/outer_instance_group.csxx) must still report CSXX2017.

### 3.2 Complex values and explicit array lengths

Use this implemented case as a minimal porting check.

```cs
using System;
using System.Numerics;
const int Rows = 1 + 1;
var z = new Complex[Rows,1] {{Complex.One},{Complex.ImaginaryOne}};
Console.WriteLine((z[0,0] * z[1,0]).Imaginary);  // 1
Console.WriteLine(new int[2,0,5] {{},{}}.GetLength(2)); // 5
```

1. In the [array parser](../src/parser/aggregates.rs), `sized_init` reuses `matrix_elements`. `SizedInit` stores original
   extent expressions, flattened elements and the observed length of each axis. Axes below
   an empty dimension have length `None`. Do not infer zero. Traverse both expression lists
   during inference, namespace resolution, generic substitution and iterator walks.
2. In [semantic checking](../src/sema.rs), extract the local constant environment as `local_constant`.
   Only with an initializer, evaluate extents as constant `int` values, reject negatives and
   compare lengths per axis. Standalone `new T[n]` still accepts runtime expressions.
   Route rank one to `array` and reuse `Matrix` for higher ranks. LLVM allocation stays unchanged.
3. Register [Complex](../stdlib/Complex.csxx) in the [standard library](../src/stdlib.rs) as a host value type with two `double` fields.
   Do not automatically pass this struct to device kernels. A future tile implementation can
   deinterleave `float` pairs into vectors after loads and interleave them before stores. Address
   physical components, validate separate real and imaginary masks in the tail and preserve
   signed zero when conjugation flips the imaginary sign.
4. Run `cargo test --test choices` and then
   `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix complex`.
   Use prefixes `explicit_extents` and `extent_` for valid extents and six negative cases.

### 3.3 Complex arrays and aliasing

`Array.TryGetFlatView<T>` now accepts structs without managed references, including `Complex`
and `(float,float)`. Port the following pieces together.

- `FlatArrayView` in [sema/collections.rs](../src/sema/collections.rs) checks the full field layout through
  `is_unmanaged_value`. Keep the original scalar checks. Adding structs to `Type::shareable_element`
  would also enable worker atomic accesses.
- When `array_views` is enabled, both inline addressing paths in [llvm/bounds.rs](../src/llvm/bounds.rs) must resolve
  the physical array before computing an address. Cover locals and mutable object fields.
  Missing either path lets optimized code read bytes after the view header as data.
- `csxx_flat_array_view` in [runtime/csxx.c](../runtime/csxx.c) reuses the exact tag, stride and owner count.
  Reject reference-bearing structs and distinct nominal types of equal width.
  Run `cargo test --release --test choices -- flat_views erased_array` to cover structs, tuples,
  same-width mismatches, expired source scope and negative cases with managed fields.

## 4 Device compiler work informed by tile-rs

One set of `.csxx` files implements the [33 public examples](gpu-tile-rs.md). Use the [dispatch table](gpu-tile-dispatch.md) as
the baseline. It separates measured CPU launches from static device plans. The [tile-rs](https://github.com/yijunyu/tile-rs)
review used [public documentation and examples](https://yijunyu.github.io/ascend-rs-docs/en/print.html). The private Rust backend was outside its scope.

### 4.1 Scalar helpers in Tile IR

The first implementation is in the branch. Port [helpers.rs](../src/gpu/tile/helpers.rs) with [TileHelpers.csxx](../tests/gpu/TileHelpers.csxx).
See [P0.78](gpu-compiler-next.md#p078-inlining-pure-scalar-helpers) for implementation and tests.

**Proposed change.** Attach a chain of call locations to `Value` so diagnostics can trace an
entry line through an inlined helper to the referenced node. A line number alone cannot identify
which invocation supplied a reused node. Keep both call and definition locations. On a cache
hit append the new origin without copying the computation. Test with two sites sharing one
`Square`. For reductions, start by allowing pure elementwise transforms before `TileRowSum`
under the same floating-point and alias constraints. Reordering across a reduction requires
proof that the reduction order is unchanged.

#### Launch-wide boolean parameters

1. [Tile IR](../src/gpu/tile.rs) recognizes `flag ? a : b` and `!flag ? a : b` in `Builder::value`. Require a
   direct entry parameter, verify its boolean type, index and inlining depth, and swap the
   arms for negation. Check purity in both branches. Reject pointer indexing, atomics, writes
   and synchronization in either one.
2. `Uniform(parameter_index, left_id, right_id)` depends on both input values. The parameter
   index is separate from value IDs. Compute last uses and keep store results alive through
   the end. Before assigning slots, propagate each selection's last use to both inputs in
   reverse topological order, including nested selections. `slot: null` reuses existing storage.
3. [Code generation](../src/gpu/tile/codegen.rs) selects a LocalTensor handle outside the A2/A3 loop. Both candidates
   still execute but selection needs no comparison mask. Copying by adding zero or multiplying
   by one can alter negative zero, subnormals or NaNs. [MLIR](../src/gpu/tile/mlir.rs) uses an `i1` argument and
   `arith.select`. Elementwise comparisons still use `cmpf`.
4. The [two-output case](../tests/gpu/TileUniform.csxx) and [C++ model](../tests/gpu/tile_uniform.cpp) cover nesting, negation, overlapping inputs
   and outputs and tail protection. Run `cargo test --release --test gpu -- tile_uniform` for
   every target's plan and all direct and transitive dependencies. Selecting two inputs directly
   gives `scratch_bytes=8192` and `mask_bytes=0`. Mixing in an elementwise comparison reuses one
   128-byte mask. `verify_gpu_mlir.py` runs host tests for five targets.

For expensive branches, consider runtime specialization. Prune unreachable nodes and recompute
live ranges for each value of the same boolean parameter. Share access checks and validate
aliases before entering the selected loop. Compare code size, peak live buffers and end-to-end
launch latency before accepting the extra code.

### 4.2 Matrix layout and broadcasting

The branch supports transposing the left, right or both operands. See [P0.79](gpu-compiler-next.md#p079-matrix-transposes-and-batch-offsets).
[TorchDevice.PhysicalMatrix](../libraries/TorchSharp/Device.csxx) requires contiguity after swapping the last two axes.
Keep the batch axis of a transposed matrix when sharing 2D weights. Treating [B,K,M] as
[K,B×M] would change the address calculation.

**Two-axis partial broadcasting passed local checks.** The [report and hardware instructions](gpu-broadcast-validation.md)
use `[2,1,3,5] @ [1,3,5,7]`. Nonempty real FP64, FP32, FP16 and BF16 device paths preserve two
batch coordinates and submit one matrix entry per product. The CPU device executor recorded
three matrix calls for forward and both backward products. Gradient reductions are separate.
Host doubles validated A2/A3 rank-four descriptors. Hardware execution, internal transfers and
performance remain open.

1. **Keep argument meanings.** [check.rs](../src/gpu/check.rs) preserves the eight-argument `TileBatchMatmul`,
   `T`, `LeftT` and `BothT` forms and adds ten-argument forms. The three pointers must share
   an element type. The other arguments are `M,K,N,a0,a1,b0,b1` in that order.
   [MatrixPlan](../src/gpu/tile/matrix.rs) stores the batch argument positions as `[[6,7],[8,9]]`. Broadcasting must
   precede flattening. `[2,1]` and `[1,2]` have equal products but generate four output batches.
2. **Validate before addressing.** On each axis require `x == y || x == 1 || y == 1` and use
   `x == 1 ? y : x` as the result length. Reject negative or incompatible axes even if another
   axis is empty. Empty outputs need no address. Otherwise check `outer <= INT_MAX / inner`
   and validate each input's capacity using its actual batch count. Never offset a null pointer
   for `K == 0`. For logical batch `p`, SIMT and MLIR compute `row=p/inner` and `col=p%inner`.
   A uses `(a0==1 ? 0 : row*a1) + (a1==1 ? 0 : col)`. Apply the same formula to B. MLIR uses
   a 64-bit `index` and checks each bound. Callers remain responsible for raw allocation capacity.
3. **Select a target.** [tile.rs](../src/gpu/tile.rs) tests `broadcast()` before `batched()` on A2/A3.
   [AscendMm](../runtime/gpu/AscendMm.csxx) calls `aclnnMm`, `aclnnBatchMatMul` and `aclnnMatmul` for zero, one and two batch
   axes respectively. Preserve singleton axes in logical shapes. A physical transpose exchanges
   only the final two storage extents and strides. An ACLNN precision policy cannot establish
   measured accumulator precision. Propagate vendor statuses unchanged and release workspace
   and descriptors even on errors.
4. **Preserve double precision.** `Float64` bypasses all three FP32 accumulation tiles.
   [Device.csxx](../libraries/TorchSharp/Device.csxx) passes [BroadcastMatmulDouble](../libraries/TorchSharp/Kernels.BroadcastMatmul64.csxx) three `double*` arguments, `m,k,n,outer,inner`
   and six booleans `shareA0,shareA1,shareB0,shareB1,ta,tb`. Two read ranges and one disjoint
   write range have lengths `(shareA0?1:outer)*(shareA1?1:inner)*m*k`,
   `(shareB0?1:outer)*(shareB1?1:inner)*k*n` and `outer*inner*m*n`. Retain checked products
   in `BlockRead` and `BlockWrite`. Emit FP64 multiply and accumulate for CUDA, software FP64
   for Ascend and a compile error if neither implementation applies. Use
   `min(65535,1+(count-1)/128)*128` as the step. Test `step>=count-p` before the final increment
   to prevent wraparound. Require `(1+2⁻⁴⁰)×1+(-1)×1` to produce `2⁻⁴⁰` and run
   `cholesky_solves` for the dependent FP64 backward path. Integer device calls throw
   `NotSupportedException`. Users can select `cpu()` explicitly.
5. **Proposed next step for padded rows.** First handle slices within a batch. Add a distinct
   `MatrixPlan` layout variant carrying the element offset relative to the allocation, real
   capacity, row and column strides and a stride per batch axis. Keep the dense ABI.
   [PhysicalMatrix](../libraries/TorchSharp/Device.csxx) should distinguish borrowing, required packing and unsupported layouts.
   Start `lo` and `hi` at the element offset. For each dimension compute `d=(size-1)*stride`
   with checked 64-bit arithmetic, then `lo+=min(d,0)` and `hi+=max(d,0)`. Handle empty axes
   before checking `0<=lo && hi<capacity`. Check byte multiplication and end address wraparound
   separately. Inputs may share storage. Output must have no internal overlap and must be disjoint
   from reads. Reject negative output strides without a proof. Start with `[2,1,3,8]` sliced by
   `narrow(3,1,5)` and multiplied by `[1,3,5,7]`. Inspect forward, broadcast gradients, padding
   canaries and `DevicePacks` before claiming that packing was eliminated.
6. **Then extend to three or more batch axes.** Today's floating-point path submits one batch
   at a time with explicit device offsets. Specialize rank at compile time, expand `div/rem`
   from the last axis to the first and zero singleton strides. Use that rule for CPU, SIMT,
   MMA and MLIR. Submit one ACLNN call only if the target SDK accepts the rank, shapes and
   layouts. Compare all 42 output matrices for `[2,1,3,4,5] @ [1,7,1,5,6]`. Test both sets of
   gradient reduction axes, empty batches and overflow. Explain any split submission and
   trace the actual path. Diagnose unsupported dtypes without changing precision or moving
   the operation to the host.

### 4.3 On-chip storage on A2/A3

The branch implements conservative stage live ranges, same-type slot reuse and reduction operand
reuse in [liveness.rs](../src/gpu/emit/body/wave/liveness.rs). See [P0.80](gpu-compiler-next.md#p080-reusing-aiv-scratch-storage). A loop containing a barrier currently occupies one interval.
The modeled mixed kernel dropped from 80 to 64 bytes per thread, raising the logical block limit
from 800 to 1,024. This does not measure hardware parallelism.

To shorten intervals, build a stage graph with conditional and back edges and record use and def.
Iterate backward to a fixed point with `liveOut[b] = union(liveIn[s])` and
`liveIn[b] = use[b] ∪ (liveOut[b] − def[b])`. A conditional write cannot count as a definition
on all paths. Preserve old values through argument evaluation, indirect writes and the final
collective. Group each stage's interference graph by type and address space. Lower loop temporaries
to scalars only if every path writes before reading. Exercise repeated voting in `Vote`,
loop-carried values in `Recycle` and address-taken variables. Compare current `gpu plan` output
and preserve resource diagnostics and error 9.

### 4.4 Tiled read-modify-write operations

The branch implements `BlockUpdate(ptr,n)`. Port `Access::Update` in [blocks.rs](../src/gpu/blocks.rs), access sets
in [effects.rs](../src/gpu/effects.rs), evaluation order in [emit/body.rs](../src/gpu/emit/body.rs) and cache coherence in [staging.hpp](../src/gpu/blocks/staging.hpp)
in that order. A thread may read data predating the launch. Record both reads and writes in
`gpu plan` under `launch_abi.effects` and budget 5,120 bytes per update. Reject cross-thread
dependencies, atomics and escaping pointers on this path.

[Block declarations](../src/gpu/blocks.rs) support `BlockRead(p,n,2)` and `BlockWrite(p,n,2)`. Each span records
`windows`. Accumulate `DataCopyPad` operations and bytes by pointer base, separating loads from
writeback. The [model](../tests/gpu/update_model.cpp) uses one AIV for a 2,048-point final radix-two stage with four blocks,
256 logical threads per block, 9,216 bytes of scratch and 4,096 floats each for input and output.
Only the window declarations differ.

| Measurement | One window | Two windows each for input and output |
|---|---:|---:|
| Input reads | 2,048 calls, 8,388,608 bytes | 8 calls, 16,384 bytes |
| Twiddle reads | 2 calls, 8,192 bytes | 2 calls, 8,192 bytes |
| Output writes | 2,048 calls, 16,384 bytes | 32 calls, 16,384 bytes |

These are requested bytes in a model. Measure alignment, barrier time and throughput separately
on hardware. Splitting sequential accesses may increase call counts, so one window remains the default.

After `bind` validates direct indexing, recognize `base + job * stride + local`. Group loop accesses
by root parameter and extract strides and constant offsets. Keep one window for sequential access.
Try two only for two contiguous streams at least a page apart. Respect explicit declarations for
unknown spacing. Add row-major matrices and interleaved right-hand columns as controls. Merge
adjacent writes only when `0 <= local < stride` and one thread owns the whole interval. Avoid
writing untouched elements across batches, tails or interleaved columns. Flush pending dirty
segments before invalidating a `BlockUpdate` read page. Preserve bounds checks and pointer
evaluation counts.

```sh
cargo test --locked --test gpu -- staged_blocks block_update independent_blocks
target/debug/csxx gpu plan libraries/TorchSharp/Kernels.csxx --backend ascend-a2
```

### 4.5 Implementing missing device intrinsics in CSharpX

1. Pass `simt` to the [prelude](../src/gpu/check.rs). On A2/A3 inject private static CSharpX implementations
   and skip the corresponding externs. Do not redeclare the same signature in the compilation
   unit. Other targets keep their external entries.
2. [inlined_only](../src/gpu/tile/helpers.rs) first hides compiler-supplied device methods, then restores reachable bodies
   by walking ordinary callers in reverse topological order. An unused method must not introduce
   headers, a TPipe or local storage.
3. [fma.csxx](../src/gpu/builtins/fma.csxx) uses integers and bit reinterpretation to preserve product precision until the
   final rounding. When extending [tile helper analysis](../src/gpu/tile/helpers.rs), add a ternary node keyed by three
   operands, element type and rounding mode for explicit fused multiply-add. Never reconstruct
   `fmaf` from separate multiply and add instructions. Keep the scalar implementation unless
   equivalence is proven. Preserve separate rounding where requested.
4. `cargo test --locked --release --test gpu -- fused_multiply_add_rounds` checks generated A2
   code. `verify_gpu_ptx.py` requires `fma.rn.f32` in the NVIDIA Fused example. Test subnormals,
   cancellation and sign bits on hardware with identical input bit patterns.
5. [gamma.csxx](../src/gpu/builtins/gamma.csxx) uses software double precision for `tgammaf` and `lgammaf`. Record implicit
   call edges per caller. Restore callees only for retained callers to avoid pulling double
   arithmetic into unrelated kernels. `cargo test --release --test gpu -- aiv_gamma` checks
   both sides of negative integers, signed zeros, reflection, overflow and dead code removal.
   `cargo test --release --bin csxx -- every_scalar_math_call` builds the full math table
   from compiler declarations.

### 4.6 Porting software double precision on Ascend

1. Inject [soft64.csxx](../src/gpu/builtins/soft64.csxx) into the private Ascend prelude. Keep `Type::Double` through semantic
   checks, generic instantiation, layout and argument capture. Use `uint64_t` only during device
   C++ emission. Use `__builtin_bit_cast` for entry scalars and pass pointers by address.
   Apply the same rules to flattened fields and implicit global arguments.
2. In [check_calls](../src/gpu/check.rs) collect implicit edges from [Helpers::called](../src/gpu/soft64.rs) alongside explicit calls.
   Order leaves before users and propagate `software_fp64` to each entry. `inlined_only` must
   retain implicit roots and dependencies. A pure copy needs no arithmetic helper.
3. In [body.rs](../src/gpu/emit/body.rs) preserve left-to-right evaluation and inspect the left operand type to
   distinguish floating-point from integer operations. Inspecting only the result would miss all
   double comparisons because they return `bool`. Compute addresses once for compound assignments
   and post-increments. Handle both `Widen` and `NumericCast` and round FP64 directly to the Half
   significand when converting.
4. Profile first. Propagate closed intervals to eliminate shifts for known exponent differences
   while retaining sticky bits. A multi-bit quotient step needs a remainder bound and tests for
   exactly half the smallest subnormal, carry into the minimum normal and overflow of the largest
   finite value. Preserve distinct rounding for separate add and multiply. Keep `software_fp64`
   visible in `gpu plan`.
5. Run `cargo test --locked --release --test gpu -- binary64 double_precision integer_intrinsics`.
   The [block case](../tests/gpu/binary64_block.cpp) runs 1, 2, 7 and 32 cores in reverse order over 4,099 input pairs, checking
   the tail, writeback bytes and guards. On hardware run
   `python3 tools/verify_gpu_precision.py target/release/csxx --backend ascend-a2`.
   Substitute `ascend-a3`, `ascend` or `nvidia` as appropriate. Record compiler options and
   check FTZ, NaN classes and negative zero.

### 4.7 Cross-grid atomic writeback

1. In [atomic.rs](../src/gpu/atomic.rs) walk descendants of actual atomic entries that lack `GridExclusive`.
   Prove that each atomic result is immediately discarded, the address is in GM and the call
   tree contains no ordinary pointer access, private address, resource handle or synchronization.
   Diagnose the entry, helper and line on failure. A caller that reads the prior value of
   `atomicAdd` cannot use a write-only implementation.
2. The [emitted signature](../src/gpu/emit.rs) passes a template boolean to helpers shared by both paths.
   Exclusive execution preserves read-modify-write and the old value. Concurrent execution
   allocates 32 bytes of VECOUT per core and uses [aiv_atomic_dma.hpp](../runtime/gpu/aiv_atomic_dma.hpp) for a four-byte store.
   Never pad the GM write to 32 bytes. Evaluate the address before the value for expressions
   such as `atomicAdd(&bins[j++],j)`.
3. Run `cargo test --locked --release --test gpu -- atomic_dma aiv_exclusive_grid`.
   On A2 and A3 run `csxx gpu run examples/GpuAtomicScatter --backend ascend-a2 --release` with
   the matching backend. Check cross-stream contention, sign boundaries, overflow, subnormals,
   tails and guards on both sides. The model covers scheduling and calling conventions.
   Compile against the target SDK to verify four-byte atomic stores on hardware.
4. [P0.138](gpu-compiler-next.md#p0138-histograms-with-mixed-access-and-cross-core-atomics) implements a restricted combination of direct `BlockRead` and `BlockAtomic`.
   [Block analysis](../src/gpu/blocks.rs) and the launcher check ranges, alignment, overflow and aliases.
   Normal input read permission does not propagate to helpers. Next, trace root arguments and
   byte ranges across calls. Reject unknown aliases. Do not lower cross-stream operations
   to ordinary single-core loads and stores.

## 5 Hardware acceptance and performance records

- The branch includes the `gpu_double` host ABI, raw bit transport and software scalar arithmetic
  described in section 4. On Ascend verify 64-bit integer shifts, high-half multiplication,
  device call stacks and eight-byte GM alignment. Where native FP64 exists, compare bits and
  runtime before switching. Keep the software mode and prohibit automatic narrowing to FP32.
- `gpu_address` passes static probes on four device targets. See section 4.7 for A2/A3 exclusive
  and concurrent paths. `GridExclusive()` is a caller guarantee about exclusive target memory
  access. The compiler must not assume it for shared pointers, cross-stream writes or concurrent grids.
- For hardware runs record at least the commit, hardware, driver, CUDA or CANN version, shapes,
  dtypes, logical layouts, actual entry, warmups, synchronization points, P50/P95, peak device
  memory, transfer bytes, maximum error and first failing coordinate. Wait for the target stream
  at the end of asynchronous measurements and turn tracing off before measuring throughput.
  Mark targets that did not run as untested.

Numerical comparisons use a Python environment with NumPy and PyTorch 2.14.

```sh
cargo test --locked --offline --test gpu -- aiv_collective aiv_exclusive warp_ simt_collective
python3 tools/verify_gpu_dispatch.py target/debug/csxx --check docs/gpu-tile-dispatch.md
python3 tools/verify_gpu_tiles.py target/debug/csxx --backend cpu
python3 tools/verify_torchsharp.py target/debug/csxx --backend cpu --device CUDA --scoped --group tensor_powers --group division_modes
```

On Linux hardware follow the [device instructions](gpu-tile-rs.md) with `nvidia`, `ascend`, `ascend-a2`
or `ascend-a3`. Selecting logical `CUDA` on the CPU backend tests host submissions, buffers and
values. It cannot substitute for a physical device.
