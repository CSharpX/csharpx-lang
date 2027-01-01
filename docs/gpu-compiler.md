# CSharpX compiler design guide for CUDA and TorchSharp

Start with [current tasks and acceptance programs](gpu-compiler-tasks.md). The [implementation notes and earlier probes](gpu-compiler-next.md)
help locate changes already implemented.

This guide is for host compiler maintainers. It uses `36771b5` as the baseline and `16f1beb` as
the first experimental implementation. Function names are more stable than line numbers.
P0 and P1 indicate suggested implementation order. Proposed types and functions in the examples
are design ideas. Separate commits make regressions easier to locate.

## Start with measured diagnostics

```sh
cargo build --locked
python3 tools/probe_gpu_compiler.py target/debug/csxx
python3 tools/probe_gpu_compiler.py target/debug/csxx --json --backend ascend
python3 tools/probe_gpu_compiler.py target/debug/csxx --require value_pattern --require gpu_address
```

Each probe creates an independent `.csxx` file. `--json` includes its source and diagnostics.
The script tolerates unsupported syntax by default. Use `--require` to name mandatory passes.
It checks the frontend only. Test behavior by execution. Avoid matching synthetic names such as
`<0:2:34:T>` literally because their spelling depends on source positions.

| Priority | Probe and baseline diagnostic | Impact | Experimental implementation |
|---|---|---|---|
| P0 | `value_pattern`, CSXX2007 | `Tensor.item<float>()` | Exact scalar matching for `T : struct`. |
| P0 | `gpu_address` used to emit `int**` | `atomicAdd(&p[i], 1)` | Address of an indexed pointer. |
| P0 | `address_field`, CSXX2015 | Direct CUDA layout checks | Writable unmanaged fields, fixed array elements and local pointer alias tracking. |
| P0 | `unmanaged` and `gpu_generic`, CSXX1002 | Generic device pointers and `DeviceBuffer<T>` | Constraints, layout checks, multi-parameter device specialization, private generics and overloads. |
| P0 | `type_equality`, CSXX1002 | Dtype selection and static specialization | Type identity comparison without runtime type handles. |
| P0 | `nested`, `nested_instance`, `nested_enum`, `nested_module`, CSXX1002/2002 | `torch.nn.Module<Tensor,Tensor>`, `torch.optim`, `torch.Tensor` | Public nested classes in nongeneric owners, arity-aware types and eight integral enum representations. |
| P0 | `operator` and `indexer`, CSXX1002 | `x * w + b` and `x[i,j]` | Arithmetic overloads and class indexers with compound assignment evaluation order. |
| P1 | `half`, CSXX2003 | FP16/BF16 storage and mixed precision | Distinct types, FP32 conversions, GPU ABI, tensor storage and scoped device conversions. MMA for SM80 and later. Ascend matrices still need hardware tests. |
| P1 | `thread_static`, CSXX1003 | `no_grad()`, current stream and device | Native TLS and managed slots isolated per task heap. Logical async context remains open. |
| P1 | `static_constant`, CSXX2005 | `cudaSuccess` after `using static Cuda` | Fields, constants and read-only checks. |
| P1 | `gpu_bool` and `gpu_double` | Kernel arguments and device capabilities | Boolean ABI, native FP64 on CPU and NVIDIA, software FP64 on Ascend. |

## Implemented changes to review independently

### Addresses of unmanaged fields and chained projections

Reproduce with `tests/compatibility/match/field_address.csxx`. The tree-sitter grammar may parse
`&p.grid[i++]` as `((&p).grid)[i++]`. Moving `&` through just one projection produces
`(&p.grid)[i++]`, which performs pointer arithmetic on entire fixed buffers. Index zero hides the error.

1. `src/parser.rs::projection` handles member access, arrow and single subscripts. Rewrite
   `Unary("&",x)` as `Unary("&",project(x))` at each level until an explicit `Group`.
   Keep the dereference inside the projection in `&p->inner.value`.
2. `src/ast.rs::Struct.auto_properties` records property names for structs and record structs.
   Merge that set in `src/namespaces.rs` for partial declarations. `Setter::Mutable` alone
   cannot distinguish writable fields from writable automatic properties. `stored_field`
   handles synthesized positional record properties separately.
3. `src/sema/aggregates.rs::check_unmanaged_address` walks real `Field` and inline array `Index`
   nodes, rejecting read-only storage and properties at every step. Require a writable unmanaged
   local or raw pointer `Deref` at the root. Apply the check to fixed array decay too.
   Keep the kernel allocator's writable unmanaged static buffer decay but exclude read-only and
   thread-local fields. Return `ptr` directly for `&*ptr`. Use `Borrow` for fields and arrays
   to reuse LLVM address generation. Loading a whole aggregate into a temporary stack slot loses
   writeback and distorts offsets.
4. `src/sema/pointers.rs::PointerFlow` tracks dependencies across locals, assignments and returns.
   See the [pointer update cases](gpu-compiler-next.md#pointer-updates) for `p = &x`, `p += step`, `*p++` and `q - p`.
   Escaping local addresses still report CSXX2015. Distinguish read-only, writable and
   nonescaping native parameters. Do not assume `nocapture` for every DllImport.
5. `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix field_address`
   runs Roslyn with `-unsafe` in Debug and Release. Compare offsets, `i++` counts, writeback
   through nested members and explicit parentheses. `cargo test --test unmanaged` checks
   managed roots, temporaries, properties, read-only reference arguments and escaping addresses.

### Public nested generics sharing a base class name

In `tests/compatibility/match/nested_arity.csxx`, `nn.Module` is the base. `nn.Module<T,R>`
and `nn.Module<A,B,R>` take one and two inputs. Initially `generics::Expansion::collect` put
all three templates under one qualified name even after the parser allowed them, causing CSXX2002.

1. `src/parser/declarations.rs::class` retains the inner class's parameters. The initial
   implementation required public access and rejected generic enclosing types, which require
   capture of outer parameters. See later implementation notes for subsequent changes.
2. Build `SourceSymbols.arities` in `src/namespaces.rs` before collecting members. Store the
   distinct arities per full declaration path, counting partial declarations once. Add an
   internal `#arityN` suffix only to generic classes with multiple arities at that path.
   Preserve symbols for zero-arity `Module`, enums and unambiguous existing types.
   Attach the struct `#members` table to the actual owner. Hide the suffix from `nameof`.
3. `Resolver::lookup_arity` filters by arity before deciding ambiguity across lexical owners,
   the current namespace and explicit and implicit imports. Retain wrong-arity candidates only
   for final diagnostics. Pass actual arities to member hiding indexes, base lists and unbound
   `nameof(Module<,>)`. Recheck template arity in `generics/rewrite.rs`.
4. `merge_partials` requires matching parameter names in the same order. Substitution must
   include method signatures and bodies as well as fields. Compare `nested_arity_partial`
   against Roslyn CS0264 and test duplicates with `nested_arity_duplicate`.
   `cargo test --test using_static nested_generic_types` checks inheritance, virtual dispatch,
   per-instantiation static fields and partials across three files.
   `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix nested_arity`
   covers Debug, Release and three negative cases.

### Casting the result of a generic invocation

Tree-sitter-c-sharp 0.24 could parse `(float)this.Get<Half>(i)` as
`((float)this.Get < Half) > (i)`. This reported CSXX2017 for a missing Get field.
`Get<int>` or parentheses around the whole call avoided it. Under [C# section 6.2.5](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/lexical-structure#625-grammar-ambiguities) an
identifier followed by valid type arguments and an opening parenthesis forms an invocation.

`src/parser.rs::Reader::validate` recognizes the nested comparison, the final identifier on
the left, a single type name and the opening parenthesis of the right operand. `call_types`
indexes the type and angle bracket span by the method identifier's ending byte offset.
`parse_uncached_with_defines` masks that range without changing lengths or newlines before
reparsing. `Reader::invocation` restores `GenericCall` or `GenericInvoke` at that offset.
Waiting for semantic failure risks already changing suffix or arithmetic precedence.
Multiple arguments and predefined types retain ordinary parsing. Run `generic_cast` and
`cargo test --test generics cast_of_a_generic_invocation` for qualified names, comments,
temporary receivers and ordinary comparisons.

- `src/parser/aggregates.rs` corrects `(&p)[i]` generated for `&p[i]` in `Reader::index`.
  Respect explicit parentheses. `src/sema.rs` recovers an address in `Checker::expr` only
  from pointer indexing that produces `Deref(ptr)`. Keep lifetime checks for arrays, strings
  and spans. Check the old value, new value and increment count for `atomicAdd(&data[i++], 9)`
  in `tests/gpu.rs`.
- `src/generics/rewrite.rs` retains `OpenTypePattern` for `where T : struct`. See [P0.59](gpu-compiler-next.md)
  for open references. In `src/sema.rs`, `Present` checks the actual type, `Capture` keeps
  the target and `Bind` evaluates once. A `float` fails an `int` pattern despite equal width.
  `tests/torchsharp.rs` covers empty tensors, multiple elements, type errors and side effects.
  This special case uses no boxing and permits neither arbitrary `(T)x` casts nor looser
  runtime type tests.

## P0.1 Enforce unmanaged constraints

```csharp
static unsafe class CopyOps {
    public static T Read<T>(T* p, int i) where T : unmanaged => p[i];
}
```

1. The parser sets `unmanaged` and `reference = Some(false)` in `src/ast.rs::ParameterRule`,
   reusing struct rules for default construction and nullable values. Reject combinations
   with `class`, `struct` or explicit `new()`. A plain `struct` constraint cannot authorize `T*`.
2. `src/generics/constraints.rs::index_bounds` records instance fields of non-ref structs.
   `violation` calls `managed_path` to report paths such as `Packet.Header.Name (string)`.
   Bound traversal at 64 levels and 4,096 visits to contain recursive or exponential growth.
   Propagate results per generic argument and reject an argument only if it affects instance
   storage. A phantom `Phantom<string>` can pass. `witnesses` sets `unmanaged_witness` on
   placeholders only for the stronger constraint.
3. `src/native_abi.rs::unmanaged_scalar` shares the scalar allowlist. Empty layouts, decimal
   and ref-like types have further ABI restrictions. Keep FFI and device checks.
   `src/generics/infer.rs::collect` infers T invariantly from `T*` and `float*`. Pointers
   themselves cannot serve as generic arguments. `tests/unmanaged.rs` covers pointers,
   forwarding, nesting and rejection. Next, share traversal budgets and memoized field
   results per closed type and distinguish recursion, depth and field count failures.
4. `src/gpu/specialize.rs::close` supports multiple unmanaged parameters. Choose default float,
   int and uint variants per kernel or repeat `--specialize 'Copy<float>'`. Each instance goes
   through `generics::specialize_device` and `Rewrite::method` for full AST substitution,
   including locals, pointers and typeof. Device signature checks and HIR then produce symbols
   such as `gpu_launch_Copy__float`. Reject duplicate aliases, reserved names, collisions and
   unsupported ABIs. Check hardware capabilities per target.
5. Keep host syntax `Kernels.Copy<float>(grid, block, a, b, n)`. A generated wrapper uses
   typeof identity to choose the exact DllImport. Host pointers are nint and scalars use
   constrained `is U` checks, avoiding boxing, bit reinterpretation and guessed addresses.
   `generics::check_instances` exposes resolved arguments after `Expansion::bind` and before
   witness creation. `analyze_host` checks direct and forwarded requests by method ID.
   Selecting only `Copy<float>` and calling `Copy<int>` must fail before device library compilation.
   See `examples/GpuGeneric`, `tests/gpu.rs` and `tests/unmanaged.rs`.
6. [GpuMixed](../examples/GpuMixed/Kernels.csxx) uses `Convert<System.Half,float>` and `Convert<float,int>`. `Entry.scalars`
   records an `Option<usize>` per formal parameter to identify the scalar type parameter.
   Pointers use `nint`. `Entry.variants` matches ordered argument lists as a whole. Defaults
   generate three homogeneous groups of float, int or uint. Private generic methods use ordinary
   inference and instantiation. Check recursion, convergence and device arguments after closing.
   `Module.symbols` disambiguates overloads by bound function ID, retaining source names and
   lines for diagnostics. Tests distinguish `Half` and `ushort` despite identical ABI widths.

Revision `5bbb3e1` removed duplicate host binding. Next, cache `Expansion::request` argument
tuples and call-site Loc in a side table to select only requested specializations and diagnose
missing instances at user calls. Recheck after kernel source or CLI list changes.
Never parse debug symbol strings for this information.

## P0.2 Compile-time typeof identity

```csharp
static class Kind {
    public static bool IsFloat<T>() => typeof(T) == typeof(float);
}
```

The initial feature accepts `typeof(A) == typeof(B)` and `!=` without requiring reflection,
boxing or type handles.

- In `src/parser.rs::Reader::expr` recognize paired `typeof_expression` operands within
  `binary_expression` and read them through `ty_or_ptr`. Store `TypeEqual(Type, Type, bool)`
  in the AST. The last field selects equality or inequality. Avoid string comparisons.
  Returning `typeof(T)` or passing it as an ordinary value retains a specific diagnostic.
- In `src/namespaces.rs` call `ty` on both operands from `Resolver::expr`. Substitute both
  in `src/generics/rewrite.rs` as for `SizeOf`. Cover arrays, built-in aliases, closed
  generics and identical simple names in different namespaces. Include both sides in dependency
  walks in `functional` and `sema/incremental.rs`.
- `src/sema.rs` validates types before folding to `constant(Bool, ...)`. Neither `sizeof` nor
  LLVM width establishes identity. Never cache a placeholder result for a real instantiation.
- `tests/type_identity.rs` checks `float` against `System.Single`, `int` against `float` and
  `List<int>` against `List<uint>`. Compile two instances of one method and inspect LLVM for
  absence of runtime queries. User aliases, open generic definitions and standalone Type
  values are outside this feature. Generic numeric `(T)x` conversion requires separate rules.

## P0.3 Nested types and source compatibility

The branch supports multiple levels of public static and instance classes, partial owners and
members, qualified access and imports of direct nested types through `using static`.
Tensor moved under torch to match [TorchSharp declarations](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Tensor.cs). See `tests/using_static.rs` and
`tests/torchsharp.rs`. The original design recorded public nongeneric children by qualified
name and proposed the following steps for generic types and access control.

Support `using static TorchSharp.torch;`, `using static TorchSharp.torch.nn;`, `torch.Tensor`
and `torch.optim.Adam(...)`. Declaring `TorchSharp.torch` as both namespace and class causes
CSXX2016. Keep the enclosing class as a type with child types.

1. Collect nested declarations in `src/parser/declarations.rs::class` and
   `src/parser/units.rs::scope`. Start with public static and ordinary nested classes in
   nongeneric owners. Record `declaring_type`, source and unique internal names, visibility
   and position per type. Avoid encoding private types as ordinary namespaces.
2. Give `src/namespaces.rs::resolve` an `(owner, simple_name, arity) -> TypeId` table.
   Resolve applicable syntax in `lookup` and `Resolver::expr` in the order of locals, members,
   nested types, enclosing types, imports and namespaces. `using static` imports only visible
   direct children. Collect every `partial class torch` fragment before binding.
3. Allow the `nn.Linear` factory to return `Modules.Linear` from another namespace. Disambiguate
   construction, method calls and calls on field values. Prevent cross-project `using static`
   from exposing internal children. Then carry outer arguments for `Outer<T>.Inner<U>`.
4. Track owner and signature changes in `src/frontend.rs` and `src/sema/incremental.rs`.
   Recheck callers on visibility changes. Test two levels, shadowing locals, cross-file
   partials, duplicate imports, ambiguities, `global using static` and inaccessible members.

### Verified enum ABI

`torch.ScalarType : sbyte` assigns 5, 6 and 15 to `Float16`, `Float32` and `BFloat16`.
`src/ast.rs::EnumRepr` records the eight integral bases. `src/parser/declarations.rs` registers
each `public enum` in the current file with its owner qualifier. Collect enums, check partial
field conflicts, then bind `using static` to prevent a cross-file `ScalarType.Float16` from
resolving as a field.

- `src/sema/enums.rs::Constants::member` decodes to i128 according to the underlying type
  before implicit increment and range checking. Distinguish a set high bit on `ulong` from
  signed overflow. Preserve nominal enum types.
- `src/llvm/ffi.rs::classify_type` and `compute_layout` reuse integer rules. With `Tag : byte`,
  `ScalarType Convert(ScalarType k, Tag t)` emits `int8_t Convert(int8_t, uint8_t)` with
  signext and zeroext respectively. Use the same widths for arrays, spans, shared atomic copies
  and `sizeof` to avoid moving two 16-bit fields as two 32-bit words.
- Run `cargo test --test enums --test native_abi --test using_static`. The C probe checks
  negatives, unsigned high bits, field offsets and return values. For future GPU enum
  parameters map `EnumRepr` to signed or unsigned fixed-width device scalars while retaining
  fully qualified enum types on the host.

### Nullable parameters and overloads

Factory defaults such as `ScalarType? dtype = null` must agree at declaration and omission.
Both paths now call `src/sema/consts.rs::parameter_default`. Emit `DefaultValue` for null.
Otherwise convert the constant to the inner type and construct `{value, true}`. Ordinary
`const ScalarType?` remains invalid. `src/sema/objects.rs` supports same-type Equals and
GetHashCode for enums so `stdlib/Nullable.csxx` specializes. All five lines from
`optional_nullable_enum_arguments_match_roslyn` in `tests/enums.rs` matched Roslyn 5.9.

Given `zeros(long, ScalarType? = null)` and `zeros(long, long, ScalarType? = null)`, the second
argument of `zeros(2, 0)` converts to enum zero or long. Roslyn reports CS0121 and CSharpX
reports CSXX2008. Keep the diagnostic. Provide a library overload ending in an int dimension
for an exact match or pass an explicit shape array.

## P0.4 Operators and indexers

```csharp
public class Tensor {
    public static Tensor operator +(Tensor x, Tensor y) => x.add(y);
    public static Tensor operator *(Tensor x, float k) => x.mul(k);
    public float this[int row, int col] {
        get => GetValue(row, col);
        set => SetValue(value, row, col);
    }
}
```

- `src/parser/declarations.rs` parses `operator_declaration`. `src/ast.rs::user_operator` maps
  unary signs, logical and bitwise negation, binary arithmetic, comparisons, AND, OR and XOR
  to internal names such as `#op_Addition` that ordinary identifiers cannot forge.
  After resolving names, `namespaces.rs` requires one operand of the declaring type,
  public static visibility, a non-void result, correct arity and no optional, ref or out parameters.
- `src/sema/overloads.rs::operator_candidate` looks up both typed HIR operands, deduplicates by
  method ID and applies `accepts_value` and `prefers` for conversions and ranking.
  Only after choosing a winner does `operator_call` construct `hir::ExprKind::Call`.
  This avoids rebinding side effects. Report both equally applicable locations.
  Keep existing scalar and SIMD paths. Capture compound targets with `hoist_lvalue`.
  `tests/user_operators.rs` checks classes, record structs, ambiguity and evaluation order.
  Review checked overloads, implicit conversions, `true/false` and nullable lifting separately
  when integrating this stage.
- `src/namespaces.rs::validate_operator_pairs` checks `==/!=`, `</>` and `<=/>=` after
  merging partials. Require identical return types and parameter order. A user-defined
  `Tensor == Tensor` may return a boolean tensor while a branch still requires a scalar bool.
  `x == null` may invoke user code. `x is null` retains the separate `Pattern` null test.
  `object.ReferenceEquals(a,b)` evaluates both references once, lowers to `Builtin::ReferenceEquals`
  and emits `icmp eq ptr`. Keep ordinary lookup if a user symbol hides `Object`.
  This original stage preceded value boxing. Run `python3 tools/verify_compat.py --prefix operator_pairs`
  against Roslyn for evaluation order, non-boolean results, cross-partial pairs, identity versus
  value comparison, result mismatches and operand order errors.
- `src/parser/declarations.rs::computed_property` reuses accessors for instance indexers.
  `method_parameters` converts `bracketed_parameter_list` to `#index_get` and `#index_set`.
  A getter accepts trailing `params`. Its setter takes a packed array followed by `value`.
  `src/parser/aggregates.rs::index` keeps existing one- and two-dimensional ASTs for arrays,
  pointers and matrices and synthesizes calls for additional indices.
  `src/sema/indexers.rs::store_index` matches the getter owner, all converted index types and
  result type before checking setter access. This separates `int` and `long` overloads.
  `assignment_target` accepts the getter only for assignment and increment. `ref` and address-of
  still require storage. This initial class implementation required value parameters and
  excluded write-only indexers, structs, defaults and ref returns.

Lower `Get()[i++] += Rhs()` in this order. If `Rhs` throws, skip the setter.

```text
receiver = evaluate(Get())
index = evaluate(i++)
old = call get_Item(receiver, index)
next = resolve_operator(+, old, evaluate(Rhs()))
call set_Item(receiver, index, next)
result = next
```

In Debug and Release, `tests/indexers.rs` checks trace `12345`, post-increment returning `old`,
lazy `??=` on a generic class, overloads, absent or private setters, no write on a throwing
second index or right operand, and rejected `ref` arguments.

## P1.1 Half precision, device arguments and alignment

`src/sema/enums.rs::cast` handles explicit conversions. Following [.NET 10 Half](https://github.com/dotnet/runtime/blob/v10.0.0/src/libraries/System.Private.CoreLib/src/System/Half.cs), integer
and decimal conversions to and from Half go through Float. Byte and sbyte convert implicitly
to Half. Preserve checked and unchecked integer overflow behavior. Stop constant folding at
16-bit floating-point nodes in `src/sema/numbers.rs::real_constant` or `(int)(Half)1.9999f`
will incorrectly produce 1. Expect zero for `(int)(Half)double.NaN` and OverflowException for
`checked((byte)(Half)(-2.75f))`.

`src/llvm/numbers.rs` truncates double directly to half with `fptrunc`. Passing
`1.0004882812500002` through float rounds incorrectly to 1. Expect `0x3c01`.
Use `__double2half` on CUDA. CPU `runtime/gpu/reduced.hpp` rounds the 53-bit significand.
For device integer casts, handle NaNs and bounds first. Cast only in-range values in C++.
Narrow integers retain the low i32 bits. `tools/verify_gpu_precision.py` checks 517,383 FP32
inputs per format and 256,007 double-to-Half-to-ushort inputs on FP64 targets. Compare NaNs by
class and other values by bits. On hardware inspect fast-math, subnormal flushing and FMA contraction.

Managed host `Half` and `BFloat16` support `ToString`, interpolation, `Equals` and `GetHashCode`.
In `src/llvm/library.rs::display_float` widen numerically before passing a format tag. An integer
formatter would print raw i16 bits. `runtime/csxx.c::roundtrips_reduced` checks both adjacent
midpoints. A normal power of two has a smaller lower gap. The shortest text for `0.015625` is
`0.01563`. In `src/llvm/collections.rs` normalize both zero hashes to 0 and all NaN hashes to the
exponent mask. Keep infinity signs. `Equals` treats two NaNs as equal. Numeric `==` still returns
false for NaN. Run `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix half_text`
and `cargo test --test reduced_float`. Freestanding output keeps single-precision printing.

The original port used float32 for ordinary tensors and introduced the following pieces.

| Layer | Implementation | Contract |
|---|---|---|
| Identity | Append `Half` and `BFloat16` to `src/ast.rs::Type`. Register `System.Half` and `CSharpX.BFloat16` with `scalar_alias`, `src/stdlib.rs::types` and namespace sets. | Resolve scope before short names. Both types are distinct from ushort. BFloat16 is an experimental CSharpX extension. |
| Specialization and layout | `src/generics/infer.rs::spell`, `src/generics.rs::is_valid_span_element`, `src/sema/spans.rs`, `src/sema/aggregates.rs` and `src/native_abi.rs` | Include the type in specialization keys. Use two bytes for sizeof, array and Span strides, FFI size and alignment. Satisfy `where T : unmanaged` while keeping overloads separate from integers. |
| Expressions | `src/sema/enums.rs::cast`, `src/sema.rs::binary_with`, `update`, `increment_step` | Initial float conversions were explicit. Promote same-format arithmetic to FP32 and round once after the operation. Comparisons yield bool. Preserve the lvalue address for compound updates. Destructuring converted HIR as Binary can panic. |
| Host | `src/llvm/numbers.rs::numeric_cast`, `src/llvm.rs::binary` and `src/llvm/ffi.rs` | Store and pass i16. Use LLVM half fpext/fptrunc for FP16 and the bit rules below for BF16. Raw bits go through [BitConverter](https://learn.microsoft.com/en-us/dotnet/api/system.bitconverter.halftouint16bits) in `stdlib/Math.csxx` without numeric conversion. |
| Device | `src/gpu/check.rs::prelude`, `src/gpu/emit/body.rs` and `runtime/gpu/reduced.hpp` | Use uint16_t in the C ABI and nint for pointers. Inject only required helpers. NVIDIA uses [CUDA FP16 conversions](https://docs.nvidia.com/cuda/cuda-math-api/cuda_math_api/group__CUDA__MATH____HALF__MISC.html). Both Ascend families use bit operations. All share the BF16 bit path. |
| Async and containers | `src/llvm/tasks.rs`, `src/llvm/gc.rs` and `src/llvm/collections.rs` | Preserve the low 16 bits in task slots. Use FP32 equality and hash semantics to keep both signs of zero together. |

For BF16 set `u = bitcast_u32(x)`. If `(u & 0x7fffffff) > 0x7f800000`, take
`(u >> 16) | 0x0040` so dropping a low NaN payload cannot create infinity.
Otherwise take `(u + 0x7fff + ((u >> 16) & 1)) >> 16` with wrapping unsigned 32-bit addition.
Reverse by zero extension, a 16-bit left shift and a bitcast to float. For FP16 subnormals,
restore the implicit bit, shift by `126 - exponent` for biased exponents 102 through 112 and
round using the discarded half and retained parity.

```sh
cargo test --test reduced_float
cargo test --test gpu precision
cargo test --test gpu generic_half
python3 tools/verify_gpu_precision.py target/debug/csxx
```

The last check uses NumPy and CPU PyTorch on 517,383 FP32 inputs per format including midpoints
of finite rounding boundaries, their closest FP32 neighbors and random bits. Compare every
non-NaN bit pattern. `examples/GpuPrecision` expands all 65,536 encodings per format on the device
side and checks mixed scalar arguments. Verify FTZ, unaligned GM access and CANN bit_cast support
separately on hardware.

The initial `TilePlan` proposal separates `storage`, `compute` and `accumulator`. Round each
slot's real byte count up to 32 before lifetime reuse. Default FP16/BF16 matrix products to
FP32 accumulation and round on store. Elementwise half arithmetic cannot reproduce that contract.
Select lower-precision accumulation only with explicit permission. Avoid double rounding through
float when folding direct double-to-16-bit casts. Let the caller choose intermediate precision.

The boolean ABI in `src/gpu/emit.rs::bindings` and `launcher` maps bool to 0/1 in CSharpX,
`int32_t` at the C boundary and `v != 0` before device entry. CPU and NVIDIA preserve FP64
literals, pointers and `fmod`. Ascend uses [CSharpX software arithmetic](../src/gpu/builtins/soft64.csxx).
`gpu plan` reports `software_fp64` per entry. Test `16777217.0 % 2.0` to detect FP32 narrowing.
Check large-array alignment, stream argument position and spilled mixed-width arguments on hardware.

## P1.2 Thread context and resource disposal

The branch implements native [ThreadStatic](https://learn.microsoft.com/en-us/dotnet/api/system.threadstaticattribute) storage. Review the following paths when porting.

1. `src/parser/declarations.rs::class_fields` recognizes the short name, `System.` qualifier
   and optional `Attribute` suffix before interop attributes. Reject arguments, duplicates,
   instance fields, constants and custom linker sections. `src/ast.rs::StaticStorage`
   distinguishes ordinary, qualified and unresolved thread fields.
2. In `src/namespaces.rs` check short-name visibility after merging imports, then normalize
   flags. Serialize the declaration into the incremental digest. An attribute-only edit must
   invalidate cached layouts. Bump the AST schema for independently versioned caches.
3. `src/sema/objects.rs::StaticEntry` passes `thread_local` to `src/hir.rs::StaticField`.
   Set `rooted` in `valid_static_type(ty, layouts, visited, rooted)` only for thread fields.
   Ordinary statics still reject managed references, arrays and structs containing references.
   Pointer targets must be unmanaged. Freestanding and Kernel cannot assume OS TLS and report CSXX2027.
4. `src/llvm.rs::lower` emits zero-initialized `internal thread_local global` on native targets.
   `Emitter::address` calls [llvm.threadlocal.address](https://llvm.org/docs/LangRef.html#llvm-threadlocal-address-intrinsic) after existing type initialization checks
   so load, store, ref and Interlocked share an address path. Initialize per type to avoid
   replaying field initializers on each worker. Single-threaded Wasm reuses GC slot lowering.
5. `cargo test --test thread_static` sets 41 on the main thread and increments atomically on
   a worker. Expect 1 on the worker and 41 on main. Remove the attribute and rebuild to obtain
   42 on both, then restore and retest. In Debug and Release also check IR thread global counts,
   invalid attributes and GC root diagnostics.

Keep logical context separate from physical TLS. At task creation, copy only scalars explicitly
allowed to flow. Before resume save the target thread's current state on the stack and install
the task snapshot. Restore on suspension, cancellation, exceptions and normal return. Avoid
moving native stream pointers or device contexts across threads with arbitrary tasks.
See [migration details](gpu-compiler-next.md#p12-managed-thread-fields) for managed thread roots, heap switches and lifetime.

Track streams and device contexts separately. Free temporary async copy buffers only after the
last stream access completes. Release only owned references to externally initialized AscendCL.
Check cleanup order on failures.

## P1.3 Importing static constants

### Accessing enclosing members from nested classes

`Supported(kind)` in the `torch.Tensor` constructor used to report CSXX2008. Qualifying it
as `torch.Supported` leaves base-field hiding and private access unresolved. The branch uses
the following order.

1. `src/namespaces.rs::resolve` collects all partials and completes import paths. Only nested
   types require `StaticMembers.outer_values` for outer fields and properties. Include private
   members separately from public `using static` candidates. Index only nonprivate base members
   for hiding and use a seen set to avoid cycles. Semantic checking decides inheritance validity.
2. `Resolver::static_value_owner` gives precedence to locals, type parameters, current and
   inherited members. Search enclosing types nearest first, stopping at the current namespace.
   Reuse type-qualified access for reads, writes, constant evaluation and receivers such as
   `Name.Substring(...)`.
3. For unqualified calls, `src/sema.rs` looks for ordinary and generic methods on the current
   class and bases, then the nearest enclosing group and finally static imports. Pass only
   `Receiver::Static` to outer types. Never invent an outer `this`. `inside_declaration`
   requires identical names or a full dot-delimited owner prefix. A plain `starts_with` would
   grant `AB.C` private access to `A`. Share this predicate with constant evaluation.
4. `cargo test --test using_static nested_lookup` covers private methods, constants, mutable
   fields, generics, multiple nesting levels, imported names, base hiding and access errors.
   Previously `Outer.Same=18` won over base `Same=10`, yielding 23 for `P()+Same`.
   Roslyn's expected result is 15.

`StaticMembers` and `Resolver::static_value` share the nearest `static_owners` scope with
methods. Exclude parameters, type parameters, locals and existing receiver members. Deduplicate
owners at one import level. List competing owners on ambiguity. Rewrite a unique hit as
`Member(TypeName(owner), name)` to reuse constant evaluation, access, `readonly` and assignment
rules. Apply this to `nameof` too. Verify with `tests/using_static.rs` and `examples/GpuPitch`.
CSXX2027 still limits managed static fields. Inlined string constants need no shared global GC root.

Dotted calls such as `CPU.ToString()` bypass the ordinary `Name` branch. Use
`Resolver::static_value_owner` in the `Call` and `GenericCall` arms of `Resolver::expr`.
After checking local values, type parameters and explicitly qualified types, look up the first
segment as an imported field or property. Prefix the original path with its owner and reuse
`Invoke/GenericInvoke`. Check that `Current.Child.Read<int>(19)` invokes the Current accessor
once, a parameter hides the import and two owners at the same level report CSXX2016.
Preserve the original call-site Loc.

## P1.4 Device address spaces and cross-target optimization

Based on compile-time validation, tiling and memory planning in the [tile-rs design guide](https://yijunyu.github.io/ascend-rs-docs/en/print.html),
retain thread coordinates and barrier semantics for ordinary CUDA-style kernels as well as
multidimensional tiles and memory ranges for regular tensor programs. A `threadIdx.x` value
cannot directly index an Ascend matrix unit.

The proposed GPU IR below consumes types, source locations and a static call graph from host HIR.

```rust
enum Space { Global, Shared, Private, UnifiedBuffer, L1, L0A, L0B, L0C }
struct Buffer { element: Element, space: Space, align: u32, bytes: u64 }
struct Region { buffer: BufferId, offset: ValueId, extent: ValueId, stride: ValueId }
struct Tile { rows: u32, cols: u32, valid_rows: ValueId, valid_cols: ValueId }
enum Effect { Read(Region), Write(Region), Barrier(Scope), Wait(EventId) }
```

1. Recognize load, store, dot, reduce and broadcast by bound intrinsic symbols in `src/hir.rs`.
   Retain input aliases and row/column layouts. `matmul(x, x)` shares a buffer but needs two
   index expressions. Do not assume restrict on all inputs.
2. Compute `offset + (rows-1)*row_stride + (cols-1)*col_stride` with checked multiply-adds.
   Return early on empty domains to prevent `0-1` underflow. Check byte scaling, alignment
   and bounds. Proving capacity requires an allocation of known size or a descriptor.
3. Reuse scratch by `(space, lifetime)`. Align offsets, track peaks per space and keep async
   sources alive through completion events. Reject over-budget shared memory before C++ emission.
   Validate both buffers and reduction scratch separately. Give L0C its own resource limits.
4. Compute block uniformity on the CFG. Block coordinates, entry scalars and constants are
   usually uniform. Thread coordinates, unproven loads and atomic results can diverge. Propagate
   into conditions, trip counts, `break`, `continue` and early returns. Summarize helper barriers
   across calls. Report the source position and divergent condition for mismatched arrival sequences.
5. Fuse elementwise operations only across edges without aliasing writes or external effects.
   `relu(x * scale + bias)` can share one traversal. FMA contraction, reduction reordering and
   lower-precision storage require explicit numerical policies. Record bytes read, bytes written
   and peak error alongside scheduling tests.
6. Use CUDA or NVVM thread grids for NVIDIA, SIMT for Ascend 950, UB transfers and vectors for
   regular A2/A3 work, and matrix operators or Cube for GEMM. Include chip capabilities in
   artifact identity. Reject unrepresentable synchronization without silent serialization.
7. Key device binaries by normalized IR, algorithm version, block shape, target architecture,
   vendor compiler and version, SDK headers, optimization level and precision flags. Write into
   a temporary directory and publish atomically. Invalidate on toolchain changes. Report host,
   device source and binary cache hits separately from runtime module reuse.

## Acceptance and regression checks

- Run `cargo test --locked --test generics --test choices --test pointers --test using_static`
  and cover `frontend_cache`, `overloads` and `namespaces`. Test AST cache invalidation with
  successive signature and body edits in one directory.
- Run `cargo test --locked --test gpu --test torchsharp`. Compare CPU first, then run
  `CSXX_TEST_GPU=nvidia cargo test --locked --test gpu torch_device_dispatch` on matching Linux
  hardware. The Ascend choices are `ascend`, `ascend-a2` and `ascend-a3`.
- Use fixed inputs to avoid generator-specific seed sequences. Cover repeated inputs, empty axes,
  batch broadcasting, partial tiles, invalid shapes, extremes and gradients. Report peak absolute
  and relative errors.
- Time compilation, context creation, upload, execution and download separately. Warm up first,
  then use events on the same stream. Report sample counts, medians and high percentiles.
  CPU reference checks cannot predict speedup.

## Measured incremental compilation changes

The same debug `csxx` built Release `GpuPitch` on Apple Silicon with the CPU reference backend.
Each stage used an isolated cache, one cold build and three warm builds. The timings include
process startup. They do not measure training or device execution.

| Stage | Warm builds in milliseconds | Median | Cache behavior |
|---|---|---:|---|
| Original bindings in a random directory each time | 632 / 653 / 607 | 632 | Frontend, object and link misses |
| Stable in-memory source paths | 417 / 415 / 413 | 415 | All three hit, device compiler still runs |
| Validate device dependencies and output | 161 / 156 / 165 | 161 | All four hit, device validation takes about 21–22 ms |

```sh
python3 tools/benchmark_gpu_build.py target/debug/csxx --repeat 10
python3 tools/benchmark_gpu_build.py target/release/csxx --backend nvidia --repeat 10 --json
cargo test --locked --test native_cache gpu_manifests
```

- `src/frontend.rs::Snapshot::load_with_generated` gives synthesized files stable logical
  paths. Path, content, defines and project owner remain in the graph key. Read bindings from
  memory and reject collisions with user inputs. Build C++ and artifacts in isolated temporary
  directories and replace existing outputs only on success.
- `src/gpu/artifact.rs::Manifest::probe` keys on device code, backend, compiler path and version,
  options, relevant environment variables and output path. `-MD -MF` collects actual headers.
  Preserve spaces in dependency paths. Apple Clang can list `SDKSettings.json` before the
  source. Recompile without a usable dependency graph.
- `src/cache.rs::file_signature` records file identity, size and nanosecond modification and
  status-change times. On a hit read the installed library and verify its digest. Only the
  manifest comes from cache. Compiler replacement, header edits, truncated output, kernel edits
  and `--no-cache` require recompilation. Host-only text edits should reuse the library.
  Use `--no-cache` for undeclared driver inputs, search order changes or in-place SDK edits.
- Time `gpu check`, `gpu plan` and device HIR separately. Measure prelude parsing, constraint
  expansion, tile planning and C++ emission before caching. A device HIR key needs kernel source,
  path, defines, intrinsic table, device capability version and compiler ABI. Never replay
  position-bearing diagnostics across files.

## Row reductions and optimization work

See the [tile-rs softmax decomposition](https://yijunyu.github.io/ascend-rs-docs/en/print.html). In `src/gpu/tile/rows.rs`, `RowPlan::recognize`
accepts only bound intrinsics with four ordered `Load(0..3)` arguments for two float pointers,
rows and columns. Reject reordered arguments, input writes and extra statements. `gpu plan`
lists pass order, AIV scratch bytes and SIMT shared memory. `rows/mlir.rs` expresses the
sequential reference with `scf.for iter_args`. `rows/vector.rs` implements multiblock AIV.

| Optimization | Implementation | Checks |
|---|---|---|
| Short rows, implemented | Choose 32, 64, 128 or 256 threads by width. Use warp XOR butterflies. Lane 0 writes one shared slot per warp. Synchronize before and after reading `work[warpLane & (warps-1)]` and reduce the same values in each subgroup. Scratch falls from 1,024 to 32 bytes, with zero or two block barriers per reduction. | Require a power-of-two warp count. Test 1, 31, 32, 33, 255, 256 and 257 columns with at least two rows per block to catch early slot reuse. |
| Single-block normalization, implemented | At `cols <= 1024` AIV keeps shifted values and exponentials in UB. At `cols <= 256` SIMT keeps one active element per thread, caching exp for softmax and shifted for log_softmax. Inactive lanes skip memory. | `verify_gpu_rows.py` counts four bytes read per element for short rows and eight for long ones. Hardware still needs DMA and vector event checks. |
| Cross-block normalization, implemented | AIV computes `m' = max(m, blockMax)`. Only if the maximum rises, scale the previous sum by `exp(m-m')` before adding `sum(exp(block-m'))`. SIMT records per-lane maxima and denominators, reduces the global maximum, rescales denominators and sums the row. Write on pass two. Initialize with the smallest finite value so later finite values can supersede all-negative-infinity segments. | Test widths 1,023, 1,024, 1,025 and 2,051 with maxima in the first and final block, negative infinity throughout, positive infinity, NaN and partial masks. CPU and MLIR references retain three passes. |
| Non-final axes | Express `TorchDevice.Rows` host packing as `outer × width × inner`. Load `((row / inner) * width + j) * inner + row % inner` on SIMT. Try 2D DMA and transpose for common AIV strides. | Compare (3,4,5) on dimensions 0, 1 and -1 and softmax backward. Empty-width sum returns zero and mean returns NaN. |
| Instruction synchronization | Track each UB slot's last writer and outstanding readers. Use distinct MTE2→V, V→MTE3 and V→S events. Wait for readers before reuse and for final DMA before leaving a loop. | Profile idle cycles and DMA overlap on CANN. Preserve the PIPE_ALL baseline until hardware verifies event placement. |

Run `python3 tools/verify_gpu_rows.py target/debug/csxx` for CPU models of generated bodies
and `python3 tools/verify_gpu_mlir.py target/debug/csxx --llvm-bin /path/to/bin` for lowered
MLIR. Then run `tools/verify_torchsharp.py` with the matching `--backend` on each device
and inspect actual kernel names in the vendor profiler.

## SIMT divergence and barriers

`src/gpu/check.rs::check_calls` propagates block, vote and warp requirements upward from call
graph leaves. Indirect helper users also need cooperative CPU threads. Before NVIDIA and Ascend
950 emission, `src/gpu/uniform.rs` conservatively treats `threadIdx`, pointer reads and atomic
old values as thread dependent. Grid and block coordinates, entry scalars and block vote results
are uniform. Propagate local bitmaps, a return bit and loop back-edge state through arguments,
expressions and control dependencies to a fixed point. Writes inside dependent branches taint
locals. Short-circuit right operands inherit left-side conditions. Return affects subsequent
statements and enclosing loops. Break and continue affect the current loop. Report file, line
and target function when only part of a block might reach a barrier.

`runtime/gpu/ascend_vote.hpp` uses one shared count and three barriers for voting. The last
prevents premature reset. Charge the slot to the 48 KiB budget and pass it implicitly down
helper chains. CPU barrier generations separate the last result from the current accumulation.
Check 12 divergent cases in `tests/gpu.rs`, `examples/GpuCollectives` and
`tools/verify_gpu_collectives.py`. The script runs both emitted bodies with CPU threads.
Device address spaces and hardware memory ordering still require device tests.

**Next step.** Summarize each return with a parameter dependency bitset and flags for
internal thread-index and memory reads. Substitute actuals at each call so one divergent call
does not taint uniform calls. Use SSA, postdominators and reconvergence to clear control
dependencies after joins. The current analysis neither proves race freedom nor detects every
repeated equal assignment. A uniform address implies a uniform value only with sufficient
read-only storage and alias evidence.

### Warp masks and source mapping

`src/gpu/warp.rs` checks 32-lane signatures, masks and widths. CUDA [warp shuffle](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#warp-shuffle-functions) takes
a mask. Ascend 950 [asc_shfl](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/ascendcopapi/docs/en/api/SIMT-API/Warp_functions/Warp_shfl_functions/asc_shfl.md) accepts only value, source lane and width. Map only uniform
block control with all-ones masks, `__activemask()` or proven aliases. For width w,
`runtime/gpu/ascend_warp.hpp` computes `lane = (x + blockDim.x * (y + blockDim.y * z)) & 31`
and `base = lane & ~(w - 1)`. Direct selection uses `base + (src & (w - 1))`. Shifts outside
the group retain the old value. XOR may read a preceding group but keeps the old value past
the upper bound. Use width 32 in the final asc_shfl to avoid passing 1 to CANN. Votes use
asc_ballot and asc_activemask. Full-mask synchronization becomes a block barrier. Measure its cost.

`src/gpu/warp/masks.rs` traces writes, arguments and return origins. See [P0.70](gpu-compiler-next.md) for match,
reduction and validation. A separate warp-uniform level could remove masks only with matching
reconvergence, exited lanes and mask provenance. CPU publishes and snapshots values by requested
participant set, including partial warps and interleaved subsets. CPU `__activemask()` assumes
all valid lanes in a physical warp have converged. It cannot represent arbitrary dynamic branches.
`tests/gpu.rs` covers 37 threads, odd/even masks, nonparticipating source lanes, width 3
and synchronization mismatches.

## P0 Device tensor ownership and asynchronous submission

See [DisposeScope.csxx](../libraries/TorchSharp/DisposeScope.csxx), [Resident.csxx](../libraries/TorchSharp/Resident.csxx) and [Device.csxx](../libraries/TorchSharp/Device.csxx).
Run `csxx gpu run examples/TorchResident --backend cpu --release`.
For 31×31 FP32, `matmul(x,x) → relu → softmax(-1) → sum → cpu()` should upload 3,844 bytes,
download four bytes, borrow three times and explicitly wait on the stream once.
Runtime counters exclude implicit driver waits, A2/A3 ACLNN workspace synchronization and
actual bus traffic measured by a profiler.

1. `StorageVersion` keeps the device base, owner token and pending download bit shared by views.
   Address contiguous views as `base + origin * ElementSize`. A writable host array invalidates
   the whole device mirror. Register each handle separately. `Lifetime.csxx::KeepStorage`
   walks parents, masks, indices and existing gradients iteratively and deduplicates by
   object ID so backward remains valid after leaving a scope.
2. `[ThreadStatic] DisposeScope current` holds the managed scope. The native list retains only
   addresses and counts. `runtime/tasks.c::restore_heap` switches heaps, so storing managed
   addresses as TLS integers is unsafe. `Find` must locate a unique token in the active chain
   of the current thread before dereferencing the device address. A recycled address cannot
   revive a stale tensor.
3. `BeginDispatch` marks pending work before first submission. Borrow same-stream results
   directly. Wait for readers before overwriting staging, downloading, unwinding or leaving
   scope. Continue cleanup after failures and retain the first nonzero status. Balance owned
   AscendCL initialization references. Increment `StorageVersion.Handles` for a view and
   decrement on explicit disposal. Release an output at its last handle if `Saved == false`.
   Retain saved forward values until scope disposal, synchronizing once before bulk cleanup.
   `LiveDeviceBytes` and `LiveDeviceAllocations` exclude temporary input slots. In
   `tests/gpu/TorchScope.csxx` nine FP32 values have three alias levels. Releasing the original
   tensor and slice leaves 36 bytes. Releasing the scalar view drops that to zero.
4. **Proposed resource analysis.** After `src/hir.rs` assign an `AllocId` per allocation
   and represent views by `(AllocId, offset, shape, stride)`. Track `(stream, sequence)` per
   submission and the last writer and last reader per stream for each buffer. Reads wait for
   the writer. Writes wait for all readers and writers. Use stream order locally and events
   with `cudaStreamWaitEvent` across streams. Preserve live sets on loop and exception edges.
5. **Proposed pool.** Start with buffers of known last use that cannot escape, expose writable
   storage or remain in backward graphs. Key by backend, device, space, alignment, capacity and
   dtype. Reuse within a stream without CPU waits. Insert events across streams. Assume escape
   for unknown external effects. Before caching `AscendMm.Run` workspace on one stream,
   establish lifetimes of executors, descriptors, metadata and workspace separately. Never
   reuse single-use executors.
6. **Proposed pinning.** Represent a borrow as a `ref struct` with a GC pin handle and
   `offset/length`. Reject suspension, capture, boxing, thread transfer and returns beyond its
   lifetime. Async H2D needs the runtime to retain the pin until completion. Start from reusable
   pinned staging as a verifiable baseline.

Run `cargo test --test gpu scoped_tensors` and
`python3 tools/verify_torchsharp.py target/debug/csxx --backend cpu --scoped`.
Add hardware cases for address reuse, interleaved streams, partial batch failure, failed
synchronization at destruction, GC pressure during copies, negative strides and invalid offsets.
Use short nested scopes per step in large loops to bound retained outputs.

## P0 Preserving M, K and N with TileMatmul

The [tile-rs design](https://yijunyu.github.io/ascend-rs-docs/en/print.html) describes separate two-stage ACLNN and PTO paths. This implementation
covers ordinary SIMT and ACLNN for three storage types. PTO and hardware performance comparisons
remain open. The following compiler path needs no TorchSharp.

```sh
csxx gpu plan examples/GpuMatmul --backend ascend-a2
csxx gpu bindings examples/GpuMatmul --backend ascend-a2
csxx gpu emit examples/GpuMatmul --backend nvidia
csxx gpu plan examples/GpuMatmul --backend nvidia --cuda-arch sm_80
csxx gpu build examples/GpuMatmul --backend nvidia --cuda-arch sm_80
csxx gpu mlir examples/GpuMatmul --backend ascend
csxx gpu run examples/GpuMatmul --backend cpu --release
```

- `src/gpu/check.rs::PRELUDE` declares `(T* a, T* b, T* c, int m, int k, int n)` for float,
  System.Half and CSharpX.BFloat16. `src/gpu/tile.rs::single_call` strips only locations and
  single-statement blocks before checking the bound external symbol.
  `matrix.rs::MatrixPlan::recognize` requires six parameter loads in declaration order.
  Swapped dimensions, extra effects and same-named user methods cannot match. `tiles` is
  target-independent. `dispatch` records the selected implementation. Modules combining matrix
  and vector code report `lowering` as `mixed`.
- `matrix.rs::simt` uses 16×16 threads, each holding 2×2 FP32 registers. Load at
  `q = y*16+x` and `q+256` with A indexed by `(q/16,q%16)` and B by `(q/32,q%32)`.
  A K tile reads at most 1,024 elements, 4,096 bytes for FP32 or 2,048 for FP16/BF16.
  Ordinary SIMT widens to FP32 after loading, uses 4,096 shared bytes and rounds once on
  store. Guard M, K and N independently, fill gaps with zero and synchronize before reads
  and reuse. A 64-bit tile index lets a bounded CTA count stride across remaining tiles.
- `src/gpu.rs` accepts `--cuda-arch` only for NVIDIA, using `sm_` followed by digits and
  an optional suffix. Pass it to nvcc and include it in the cache key. Omission keeps compiler
  defaults. `gpu plan` distinguishes compiler-selected dispatch, SIMT and `cuda-mma-m16n8k16`.
  Keep FP32 without implicit TF32. `matrix/mma.rs` guards FP16 and BF16 instructions with
  `__CUDA_ARCH__ >= 800`. See the [PTX m16n8k16 fragment layout](https://docs.nvidia.com/cuda/parallel-thread-execution/index.html#warp-level-matrix-fragment-mma-16816-float).
  Store `A[32][18]` and transposed `Bt[32][18]` in 2,304 shared bytes, padding bounds with zero.
  Set `tid=16*y+x, w=tid/32, g=(tid%32)/4, p=2*(tid%4)`. Arrange eight warps as 2×4.
  Use `r=16*(w/4)+g` and `c=8*(w%4)`. A's four 32-bit registers hold
  `(r,p),(r+8,p),(r,p+8),(r+8,p+8)` and Bt's two hold `(c+g,p),(c+g,p+8)`.
  Pack adjacent columns low 16 bits first. Results are `(r,c+p)`, `(r,c+p+1)`,
  `(r+8,c+p)` and `(r+8,c+p+1)`. Guard final writes so all lanes participate in MMA.
  `tests/gpu/mma_model.hpp` reconstructs both fragments and checks layouts, indices and
  access counts. Run `tools/verify_gpu_ptx.py` with `--arch sm_75` and `--arch sm_80`.
  Next, use `nvcc -Xptxas=-v` for registers and spills. Measure bank conflicts, Tensor Core
  usage and errors by K tail. CPU models cannot predict actual device rounding.
- `matrix.rs::mlir` checks nonnegative extents before converting to index. For nonempty
  output, bound `M*K`, `K*N` and `M*N` by int.MaxValue and memref capacities. The innermost
  of three scf.for loops carries a FP32 partial sum in iter_args. K=0 keeps its initial value.
  M=0 or N=0 touches no buffers. For f16/bf16 memrefs, use arith.extf after loads and
  arith.truncf before stores. For raw pointers check address range wraparound. A and B can
  alias but C must be disjoint from both.
- `src/gpu/emit.rs::bindings` emits direct host calls to `CSharpX.Gpu.AscendMm.Run` on A2/A3.
  [aclDataType](https://www.hiascend.com/document/detail/en/canncommercial/850/API/appdevgapi/aclcppdevg_03_1346.html) uses 0, 1 and 27 for FP32, FP16 and BF16. Translate TorchSharp's 6, 5 and 15.
  `KEEP_DTYPE` leaves internal accumulation to the library. Check precision per CANN version.
  `runtime/gpu/AscendMm.csxx` builds three ND descriptors, queries and allocates workspace
  as needed and uses a borrowed or new stream. Synchronize even after execution failure
  and retain the first error during cleanup. A matrix-only module builds even with a nonexistent
  `CSXX_BISHENG`. Mixed modules still need the device toolchain.
- `tools/verify_gpu_rows.py` checks 12 M/K/N combinations including odd tails, empty axes
  and shared inputs. Force one block to cycle through all tiles. Expect `M*K*ceil(N/32)`
  loads for A and `K*N*ceil(M/32)` for B. `tools/verify_gpu_mlir.py` runs the same inputs
  through independent lowering. `tests/gpu/ascend_abi.c` exercises generated bindings with
  zero or nonzero workspace, failure and external stream reuse. Hardware alignment, FMA
  accuracy, occupancy and bus traffic remain unverified.

For `[B,M,K] @ [K,N]`, `Ops.csxx::BatchedMatmul` collapses the first axes to issue
`[B*M,K] @ [K,N]` once. Do the same in backward. Rounding each batch's `X.T @ dY` to BF16
before summation changed 6.84375 to 6.875 in `tools/verify_torchsharp.py::precision`.
`Autograd.csxx::MatrixGradient` now flattens X and dY to matching row counts for one contraction.
The value passed elementwise checks on native CPU and the simulated device.

### Independent follow-up optimizations

1. `MatrixPlan` has `dtype`, `element_bytes` and `accumulate`. For mixed inputs or FP32 output
   separate `element_a`, `element_b` and `element_c` for capacities and ABI. Keep default `f32`
   precision. Select by dtype, alignment, layout, chip and each dimension's remainder.
2. Trace `matmul(x, w.transpose(-1,-2))` through `Tensor.steps`. Preserve base and leading
   dimension for contiguous `(cols,1)` and transposed `(1,rows)`. Pack only other strided
   layouts. Specialize transposed B as `B[col*ldb + k]` and convert to shared layout on load.
3. Collapse compatible broadcast prefixes to `batch, stride_a, stride_b, stride_c`.
   Full reuse has stride zero. Keep offsets for prefixes that cannot collapse. Decode batch
   and tile from the linear CTA number once per block. Check BatchMatMul broadcast and stride
   support before selecting a vendor operator on A2/A3.
4. Tune on fixed aspect ratios with cold and warm samples. Separate H2D, kernel, D2H,
   compilation and initialization. Use isolated CUDA or ACL events around repeated submissions
   after warmup. Record peak scratch, registers, occupancy and device name. Compare every
   candidate with double-precision CPU and tail guards. Report row, column, K and tolerance on
   mismatch. Exclude failing candidates from the tuning cache.

## P1 Three-dimensional transfers and aggregate ABI

`runtime/gpu/Volume.csxx` follows the [CUDA 12.6 parameter structures](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/structcudaMemcpy3DParms.html). On 64-bit hosts
`cudaExtent` and `cudaPos` each occupy 24 bytes, `cudaPitchedPtr` 32 and `cudaMemcpy3DParms` 160.
Offsets of `srcPos/srcPtr/dstArray/dstPos/dstPtr/extent/kind` are 8, 32, 64, 72, 96, 128 and
152 bytes. The final 32-bit integer precedes four padding bytes. malloc3D uses an out pointer
and by-value extent. memset3D passes two large structs by value. memcpy3D takes a reference.
Test FFI lowering on Linux x86_64, Linux AArch64 and macOS AArch64 independently.

- `src/native_abi.rs::is_ffi_type` checks eligibility. Use platform ABI classification because
  the LLVM aggregate alone cannot establish C argument layout. `tests/gpu/cuda_volume.c` covers
  dimensions above 32 bits, nested offsets, the final stream argument and nonzero returns.
- In `VolumeRegion` check X against width, Y against height, pitch and logical row height.
  Use subtraction or division before arithmetic can overflow. Each slice spans the allocation's
  `pitch * ysize`. Validate the final byte of the final slice before submitting the first.
  Raw descriptors lack depth. A compiler `AllocId` side table could supply it.
- `CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" cargo test --test gpu volume_` uses real headers.
  Without them an independent C layout is used. Check differing pitches, partial copies, slice
  offsets and every row's padding with `csxx gpu run examples/GpuVolume --backend cpu --release`,
  then repeat on both vendors' devices.

## P0 Layout analysis from GQA addresses

See `src/gpu/tile/attention.rs`, `attention/vector.rs`, `attention/mlir.rs` and
`libraries/TorchSharp/OnlineAttention.csxx`. The [tile-rs multibackend decode example](https://yijunyu.github.io/ascend-rs-docs/en/print.html)
motivated a test with 12 query heads, two KV heads and 128 channels per head.
CSharpX generates its own implementation and uses none of that project's compiler or timing data.

```sh
csxx gpu plan examples/TorchDecode --backend ascend-a2
csxx gpu emit examples/TorchDecode --backend nvidia
csxx gpu mlir examples/TorchDecode --backend ascend
csxx gpu run examples/TorchDecode --backend cpu --release
cargo test --test gpu -- online_attention grouped_decode
python3 tools/verify_gpu_rows.py target/debug/csxx
python3 tools/verify_gpu_mlir.py target/debug/csxx --llvm-bin /path/to/llvm/bin
```

### Implemented shape, access and reduction contracts

1. `TileAttention` takes four FP32 pointers followed by `heads=B*Hq`, `groups=Hq/Hkv`, `L`,
   `S`, `D`, `Dv`, `causal` and `scale`. Require `groups>0` dividing `heads`.
   D and Dv are independent in [1,256]. Compute `nq=heads*L` and `nk=heads/groups*S` in 64 bits.
   Bound both by `int.MaxValue/max(D,Dv)` before constructing half-open byte ranges.
   Reject output overlap with any input. For `nq=0` do nothing. For `S=0` allow empty K/V and
   zero the output. MLIR also checks all four memref capacities.
2. Q row `r` starts at `r*D`. Set `h=r/L` and `base=(h/groups)*S`. The j-th K and V start at
   `(base+j)*D` and `(base+j)*Dv`. A top-left causal mask limits `j<min(S,r%L+1)`.
   For one-row incremental queries that should see the entire valid cache, supply valid K/V
   and disable this mask. A bottom-right causal mask has different semantics.
3. Initialize the maximum to the lowest finite FP32 value and the denominator and unnormalized
   output vector to zero. For `s=dot(q,k)*scale` compute `h=max(m,s)`, `a=exp(m-h)` and
   `b=exp(s-h)`. Update `o=o*a+v*b`, `l=l*a+b` and `m=h`. Divide `o/l` once at the end,
   returning zero when `l=0`. To merge partitions, rescale both partial sums relative to
   the new maximum.
4. For short sequences and multirow paths, NVIDIA and Ascend 950 put four independent
   32-thread warps in a CTA. Each thread keeps up to eight Q and eight O elements at
   `lane+32*t`. Reduce dot products with XOR steps 16, 8, 4, 2, 1. Mask tail accesses while
   executing all shuffles. Do not synchronize a block inside loops with warp-dependent trip
   counts. For `L=1, S>=128, causal=0` use [group pairing and four-way merge](gpu-compiler-next.md#gqa-strides-partitions-and-merging).
   On A2/A3 each AIV strides over rows or head pairs. Use 32-byte aligned UB with seven
   256-FP32 regions for two Q rows, K/V, products, reduction scratch and two O rows, plus
   three eight-FP32 regions for dot products, scalars and exponentials. Total scratch is
   7,264 bytes. Prove dependencies before replacing conservative full pipeline barriers.
5. `TryOnlineAttention` selects fusion only without gradients or an additional mask and with
   `p=0`. Widen FP16/BF16 to FP32, then store in the original type. Training uses
   `GroupQueries` to reshape `[B,Hq,L,D]` into `[B,Hkv,groups,L,D]` and inserts a singleton
   grouping axis in K and V. Broadcast offsets in `BatchedMatmul` reuse a matrix and `SumTo`
   collects shared-head gradients. Training still stores attention scores.
   `tools/verify_torchsharp.py` compares causal, GQA and fully masked outputs and Q/K/V/mask
   gradients with PyTorch's math backend.
6. Check `DisposeScope` upload, download, allocation and synchronization counters. The FP32 case
   uploads `(12+2*2*257)*128*4=532480` bytes, downloads `12*128*4=6144` bytes and makes four device
   allocations. SIMT and AIV models assert `heads*L*D + heads*sum(valid_j)*(D+Dv)` input
   element reads. This excludes driver internals. Measure throughput, spills, pipelines and
   device numerical error on hardware.

### Device views and proposed compiler layout descriptors

Following the [tile-rs KV cache and memory planning discussion](https://yijunyu.github.io/ascend-rs-docs/en/print.html), start with a measurable
library baseline. [DeviceViews.csxx](../libraries/TorchSharp/DeviceViews.csxx) packs active strided views on their current device.
Reuse input slots by queuing overwrites on the same stream if capacity permits. When growing,
wait for the last use. `clone`, incompatible `reshape` and `to(copy:true)` use independent
outputs. `DisposeScope.DevicePacks` and `DevicePackBytes` count logical packs and destination
bytes, excluding plain `cudaMemcpyDeviceToDevice` calls. Host reads of slices may still
download the entire allocation.

1. In `Layout.csxx` validate views and skip singleton axes, whose strides may exceed 32 bits.
   From the final axis merge when `outerStep == innerStep * innerSize`, widening before
   multiplication. Adjacent zero strides can merge too. Active indices stay in the int range
   of the original storage.
2. Pass up to four merged active axes to `Gather16/32` per launch. The GPU projects a logical
   index with three integer divisions. Split extra axes by prefix on the host. Use
   `Address(first)` as the input offset and `first` as the output offset. Integer payloads
   preserve signaling NaNs, negative zero and BF16 bits.
3. Move a reduction axis to the end without disturbing other axes. For softmax invert the
   permutation on output. The two strided KV inputs in [TorchViews](../examples/TorchViews/Program.csxx) dropped from two packs
   to zero while returning only 1,088 bytes. `cargo test --test gpu -- scoped_tensors grouped_decode`
   also covers a six-dimensional transpose, stride two, zero stride, expired owners and all
   65,536 encodings each for FP16 and BF16.

[TileAttentionStrided](../src/gpu/tile/attention/layout.rs) fuses address projection into the consumer. Append `kvHeads` per batch
to the original 12 `TileAttention` arguments. For Q, K and V in turn append
`offset, batchStride, headStride, rowStride, capacity` as nonnegative int element counts.
Pointers reference allocation bases. Keep the final axis contiguous and allocate an independent
dense output. `gpu plan` gives the fixed order in `view_args`.

```text
qHeads = kvHeads * groups
batch  = (row / rows) / qHeads
qh     = (row / rows) % qHeads
kh     = qh / groups
qBase  = qOffset + batch*qBatch + qh*qHead + (row%rows)*qRow
kBase  = kOffset + batch*kBatch + kh*kHead
vBase  = vOffset + batch*vBatch + kh*vHead
key[j,c]   = K[kBase + j*kRow + c]
value[j,c] = V[vBase + j*vRow + c]
```

`heads` includes batches. Before computing `qHeads` require `groups > 0`, `heads % groups == 0`,
`kvHeads > 0` and `(heads/groups) % kvHeads == 0`. For nonempty inputs check
`offset + channels <= capacity`, then add `(n-1)*stride` separately for batch, head and row,
checking capacity after each int64 step. Adding three 32-bit products at once can overflow
int64. MLIR also checks `capacity <= memref.dim(arg,0)`. Pack only the input whose axes cannot
be represented. `tools/verify_gpu_mlir.py` and `tools/verify_gpu_rows.py` fill gaps with NaNs
and test batch broadcasting, row strides, nonzero offsets and odd channel counts.
`cargo test --test gpu -- strided_attention` checks invalid capacity, negative stride, wrong
argument positions and aliases. Next let high-rank transposes load dynamic descriptors by tile
to avoid launching once per prefix.

Ordinary `T*` lacks allocation length. The generic `Tensor.BorrowDevice` path accepts dense
views only. Transposes, gapped KV caches and sliding windows otherwise need packing.
Keep the raw ABI and add the proposed tile IR metadata below. Individual parameters avoid
initial C++ and C# struct alignment differences.

```rust
struct ViewOperand {
    allocation: ValueId,      // Base address of the allocation before slicing
    allocation_bytes: ValueId,
    offset_elements: ValueId,
    sizes: Vec<ValueId>,
    strides: Vec<ValueId>,     // Stride in elements for each axis
    element: ElementType,
    access: Access,            // Read, Write, ReadWrite
    space: AddressSpace,       // Global, Shared, Local, UnifiedBuffer
    guaranteed_alignment: u32,
}
```

- Construct ViewOperand in `src/gpu/tile.rs` between intrinsic recognition and dispatch.
  Reject negative extents and mark empty axes as no access. Otherwise compute
  `checked_mul(size-1,stride)` and add negative spans to the low bound and positive spans
  to the high bound with checked arithmetic. Require a nonnegative first element and
  `(highest+1)*element_bytes <= allocation_bytes`. A view's `numel` cannot bound its span.
- Address `allocation+(offset+Σ index_i*stride_i)*element_bytes`. Allow read-only zero-stride
  broadcasts. Reject zero-stride writes to axes longer than one. For remaining write views,
  sort by absolute stride and prove each stride exceeds the span covered so far.
  Pack or diagnose on failure. Apply LLVM `noalias` to two views sharing an allocation only
  with a disjointness proof.
- Detect contiguous rows with `stride[-1]=1`, transposes with `stride[-2]=1` and zero batch
  or head strides. Start with projected SIMT loads, then implement row-wise UB `DataCopyPad`.
  Split rows when descriptor fields cannot hold the span. Choose load width from shared
  alignment of the base, byte offset and non-final byte strides. Mask or scalarize tails
  without reading the next row.
- In `src/gpu/tile/mlir.rs` consider `memref.reinterpret_cast` for dynamic offsets and strides,
  retaining base capacity assertions. Add a strided borrow in `Resident.csxx` returning the
  `StorageVersion` owner, allocation base, original element count and layout. Keep dense
  `BorrowDevice` restrictions for existing consumers. Cache by layout class, type, flags and
  capabilities. Dynamic token counts rarely need to enter a code key.
- Test `transpose(1,2)`, `narrow(-2,5,257)`, stride-two slices, zero-stride `expand`,
  multibatch KV with spare capacity, near-boundary offsets, aliasing views, invalid broadcast
  writes and empty axes. Compare against explicit `contiguous()` before enforcing no extra
  device round trips.

## Lowering streams, events and memory ordering

See [Streams.csxx](../runtime/gpu/Streams.csxx), the [two-stream example](../examples/GpuStreams/Program.csxx) and [GPU tests](../tests/gpu.rs).
CSharpX can explicitly queue operations. Compiler-inserted events, deferred destruction and
automatic reuse remain proposed work.

| Operation | NVIDIA ABI | Ascend adaptation and compiler constraints |
|---|---|---|
| `cudaDeviceGetStreamPriorityRange` | Two `int*` arguments, least then greatest | `aclrtDeviceGetStreamPriorityRange`. Range-check signed values first. |
| `cudaStreamCreateWithPriority` | `void**,uint32_t,int32_t` | Clamp to the device range, convert to `uint32_t` and call `aclrtCreateStreamWithConfig(&s,selected,0)`. CUDA bit 0 cannot directly select CANN FAST_LAUNCH. |
| `cudaStreamGetId` | `unsigned long long*` | Receive `aclrtStreamGetId` through a local `int32_t*` and zero-extend. Treat the ID as observational and track allocation generations separately. |
| `cudaEventCreateWithFlags` | `void**,uint32_t` | Use 1 for synchronization in `aclrtCreateEventWithFlag` and combine with 8 for timing. Translate CUDA bits explicitly. Reject IPC and external capture. |
| `cudaMallocAsync/freeAsync` | `size_t` size and stream last | Ascend allocates immediately and waits on the given stream before freeing. Keep the allocation on wait failure. CPU runs synchronously. Only NVIDIA uses a native pool. |

Assign each allocation `(context,device,allocation_id,generation)` and share that key across views.
Emit `read`, `write`, `record`, `wait`, `hostObserve` and `free` effects in program order with
`(stream,epoch)`. Merge aliased input/output ranges in one kernel to read-write before updating
state. Use declared effects for external calls or conservatively assume borrowed storage escapes.
Avoid LLVM `readnone`, `readonly` and `speculatable` on queued external calls.

```text
before_read(a,s)    = wait_foreign(s, a.last_writer)
before_write(a,s)   = wait_foreign(s, a.last_writer ∪ a.readers)
after_submit_read   = a.readers[s] := epoch
after_submit_write  = a.last_writer := (s,epoch), a.readers := {}
before_recycle(a,s) = before_write(a,s)
```

Advance epochs only on successful submission. Each event recording creates a new version.
Verify that recording was queued before a foreign wait because some runtimes treat an unrecorded
event as complete. Keep possible producers at joins or insert synchronization on incoming edges.
Wait for D2H completion before host use or releasing pinned pages. Preserve the first destruction
error and quarantine possibly live storage after failed waits. Independent streams need explicit
dependencies. CANN cannot be assumed to provide CUDA legacy default-stream ordering.

`CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" cargo test --test gpu -- stream_ ascend_ffi` covers
real headers, wide values, negative priorities, error codes, handle reuse and retry after a
failed wait. On hardware repeat accesses to one allocation from two streams and test priority
ranges, event re-recording, absent pool support and async submission failures.
See [CUDA 12.6](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__STREAM.html), [CANN streams](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/06_stream_management.md) and [CANN events](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/07_event_management.md).

## P0 Separate storage, computation and result types

[NumericStorage](../libraries/TorchSharp/NumericStorage.csxx) and [DType](../libraries/TorchSharp/DType.csxx) support ten basic types. Host [NumericOps](../libraries/TorchSharp/NumericOps.csxx) retains Int64 and
Float64. Device copies use one-, two-, four- or eight-byte payloads. Full integer and FP64
arithmetic lowering requires more than payload support. The original compiler proposal follows.

1. Give each `src/gpu/tile.rs` SSA value `storage_ty, compute_ty, result_ty`. Storage determines
   addressing and access width. The operator selects accumulation. Convert only at required
   nodes. `sum(Bool)` loads i8, compares with zero and zero-extends to i64 before accumulating.
   Sign-extend `sum(Int32)` to i64. Never route `sum(Int64)` through float or double. Convert
   before true integer division. One global `promoted_type` cannot express these steps.
2. Retain scalar versus positive rank through type resolution. Prefer dimensioned tensors
   within a category, ordering floating-point above integer above boolean. Byte and Int8
   promote to Int16. Half and BFloat16 promote to Float32. Compare `promote_types`,
   `result_type` and `can_cast` for all 100 pairs with [PyTorch rules](https://docs.pytorch.org/docs/2.14/tensor_attributes.html) in
   `tools/verify_torchsharp.py`.
3. In `src/gpu/emit.rs` and `src/gpu/emit/body.rs` distinguish CUDA C++ signed overflow from
   CSharpX unchecked modular arithmetic. Add, subtract and multiply at the same unsigned width
   and reinterpret the result. Avoid speculative LLVM `nsw/nuw`. Handle zero divisors,
   minimum signed values divided by -1 and masked shift counts separately. Point diagnostics
   at the operator and prohibit silent FP32 narrowing.
4. Host boolean storage uses one byte per element. Load with `icmp ne i8 %value, 0` and store
   with `zext i1 %predicate to i8`. `trunc i8 to i1` would treat 2 as false.
   `PackBytes/UnpackBytes` convert `sbyte[]/bool[]` per element. Follow
   `Intrinsic.CopyShortsToPtr` and its FromPtr counterpart in `src/sema/library.rs` for direct
   signed byte copies while retaining bool normalization.
5. Derive MLIR entry memref types from pointer elements in place of fixed `memref<?xf32>`.
   Use i8 for booleans in storage and i1 for comparisons. Unsupported Ascend FP64 math
   requires an explicit host choice or a diagnostic. `Gather64` can still copy payloads.
   `tests/gpu/TorchNumeric.csxx` covers `9007199254740993L`, Int32 overflow, adjacent Float64
   values, overlapping copies and actual device byte counts.

### Masks, narrow integers and operator boundaries

- `src/gpu/check.rs::parameter` accepts Byte, SByte, Short and UShort scalar parameters and
  private helper results. `src/gpu/emit.rs::widen_integer` uses int32 for external launchers
  and generated P/Invoke, restoring `uint8_t/int8_t/int16_t/uint16_t` before device entry.
  Internal functions retain narrow types. This avoids platform-specific upper register bits.
  `cargo test --test gpu -- narrow_integers` covers 255, -128, -32768, 65535 and `Fill<byte>`.
  Normalize boolean scalars to 0/1 and pass half formats by raw bits.
- `Comparison.csxx` and `DeviceMasks.csxx` store comparison results in one byte.
  `where` promotes the value operands and selects raw 1/2/4/8-byte payloads.
  In backward replace the unselected upstream gradient with zero. `gradient * mask` would
  propagate NaN from an unselected branch. `GradNode.AuxiliaryVersion` detects mask writes
  before backward. Next, add comparisons and selects to `MapPlan` and keep single-consumer
  masks as register predicates. Write i8 across kernels only. Expand compressed AIV comparison
  masks through CANN or keep them in the same fused block.
- `python3 tools/verify_torchsharp.py target/debug/csxx --backend cpu --device CUDA --scoped --group comparison_masks`
  checks integers, floats, gradients of both branches and masks on identical inputs.
  Use `--group typed_numbers` for 100 type pairs or omit `--group` to run all groups.

### From row indices to device gather and backward scatter

`libraries/TorchSharp/Gather.csxx` represents `index_select(x,0,ids)` as `(starts[],width)`.
For `x[3,2]` and `ids=[2,1,2]` use `starts=[4,2,4]` and `width=2`. Fold axes before a different
selection axis into the row number. `gather` allows smaller prefixes on other axes.
`take_along_dim` supports broadcasting. `AdvancedIndex.csxx` first broadcasts tensor indices,
keeping whole trailing channel blocks. Boolean mask dimensions must match exactly.
Validate `0 <= start <= count-width` for every block before the first write.

- `DeviceIndex.csxx` uploads int32 offsets and `Kernels.Index8/16/32/64` move by storage width.
  Device-produced indices can force synchronized readback. Consider a `src/gpu/tile.rs`
  `GatherPlan { axis, outer, extent, inner, index_kind, negative_mode }`. Read int32/int64
  directly. Add extent once for negative `take` or advanced indices only. Check in int64 before
  narrowing. Suppress the invalid lane's access and record the first logical error with
  `atomicMin`. Check status at `scope.Synchronize` and before downloads. Strict synchronous
  APIs must wait for validation.
- Group by `row=linear/inner` and `col=linear%inner`. Move contiguous channels by warp or
  AIV block. Require the base, channel byte width and source stride all aligned to 16 for
  128-bit access. Exclude broadcast zero strides from contiguous merging. Skip launches for
  empty indices or channels.
- `Scatter.csxx::GroupWrites` performs stable counting sort by destination block.
  For `starts=[4,2,4]`, `width=2` and `elements=6` it produces `runs=[4,4,5,7,2,0,4]`.
  The first four entries delimit runs. The final three are source element offsets.
  `Kernels.AddBlocks` assigns one destination element per thread. Read from `runs[row]` up to
  `runs[row+1]`, combine source and original values and write once without racing updates.
  `Write8/16/32/64` read only the final position of each run. `BlockGradient` accumulates from
  zero and divides by source block frequency, skipping padding with zero divisor. Widen
  FP16/BF16 backward accumulation to FP32. Storage costs `4*(destination_blocks+1+source_blocks)`
  bytes. Grouping pays off more for wider contiguous feature axes.
- Follow [PyTorch 2.14 CPU dispatch](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/TensorAdvancedIndexing.cpp#L1092-L1165) for `index_add`. On the first or last axis with rank>1,
  Int64 indices and alpha=1 use wider `scatter_add`. Other paths round after each update.
  Test `2048,1,-2048` for FP16 and `256,1,-256` for BF16. Cast non-unit alpha to the storage
  type before multiplication. SIMD contraction may change the last bits.
- Replace host sorting with device histograms, tiled prefix sums and stable placement.
  Assign blocks disjoint ranges in input order and derive local rank with ballot and popcount.
  Skip grouping for `index_copy` only when uniqueness is proven. Entries one and three of
  `[2,1,2]` must both contribute to row 2. Use `1e20,-1e20,1` to detect reordering.
  Run `cargo test --test torchsharp scatter_index` and `--group scatter_updates --group embeddings`.
- `cargo test --test torchsharp index_selection` checks index mutations, no partial writes
  before errors and large integers. The `--group indexed` reference compares 30 tensors
  and 766 values covering noncontiguous layouts, scalar booleans, duplicate indices,
  broadcasting, empty axes and all supported storage types.

## P0 Read linear weights directly during decode

The [tile-rs decode analysis](https://yijunyu.github.io/ascend-rs-docs/en/print.html) treats single-token projections separately from large matrix
products. Reproduce with `MatmulT` in `examples/GpuMatmul` and two consecutive
`linear([1,1536],[33,1536])` calls in `tests/gpu.rs`. Put the weights in scope first.
Expect one upload each for input and weight, four device allocations, zero `DevicePacks`
and no download before first output access. These counters exclude vendor temporaries.

1. Before `DisposeScope.Input`, `libraries/TorchSharp/Device.csxx::Run` checks
   `B.stride(-2)==1 && B.stride(-1)==K` and physical contiguity after undoing the transpose.
   Send only the physical view to the device. Retain logical `B` in autograd and keep batch
   and origin offsets. Explicitly pack gapped rows and broadcast views when needed.
2. `src/gpu/check.rs` adds three `TileMatmulT` overloads. `src/gpu/tile/matrix.rs` records
   `MatrixPlan.right_transposed`. MLIR addresses B at `j*K+p`. A single row still uses a
   16×16 CTA. Flatten `tid=y*16+x`, then compute `warp=tid/32`. Each warp reads one weight
   row at `p=lane+32*t`. Tail lanes contribute zero and only lane 0 writes. No CTA barrier is
   needed. Advance by eight output channels per block.
3. For multiple rows `q%16` selects K and `q/16` selects N. A right shared stride of 34 floats
   lets the two half-warps write 16 consecutive K values into odd and even banks.
   Each block uses 4,224 shared bytes. SM80+ 16-bit MMA writes directly into shared `[N,K]`
   with 18 elements per row. `tools/verify_gpu_rows.py` counts both operands' reads and checks
   tails and sentinels. `tools/verify_gpu_mlir.py` tests 14 shapes per layout and type.
4. `runtime/gpu/AscendMm.csxx::Matrix` stores logical shape, strides and storage shape as
   three int64 pairs in 48 bytes. For the right operand use `[K,N]`, `[1,K]` and `[N,K]`
   following the [CANN transpose example](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/910/API/aolapi/operatorlist_00019.html). The double uses both strides for multiplication.
   On hardware measure `aclnnMmGetWorkspaceSize`, `aclnnMm` and wait time separately to expose
   internal reordering by operator, chip and dtype.
5. A proposed `MatrixPlan.single_row_strategy` could choose variants by K, N, device and
   weight alignment. Compare one output per warp, multiple outputs reusing x in a warp
   and multiple warps sharing a long K. Test `K=128/1536/8960` and `N=1/128/1536/151936`.
   Compare the FP32 reference before measuring warm p50/p95, bandwidth, registers and spills.
   Keep the current strategy until device data exists.

## P0 Fuse normalization reductions and elementwise work

In `src/gpu/tile/norm.rs`, `TileRmsNorm`, `TileLayerNorm` and `TileAddRmsNorm` share `NormPlan`.
`buffers` lists pointers in ABI order followed by `int rows, int width, float eps`.
Allow optional weights, plus a weighted bias variant for LayerNorm. The residual form takes
`x,residual,weight,sum,y`. Read-only buffers may alias. Check `rows <= int.MaxValue / width`
and byte range ends, then prove each output disjoint from all preceding ranges. Return early
for zero rows. Other rows require positive width.

`TileRowVarMean` and `TileRowStdMean` share the plan. `NormPlan::recognize` requires ordered
`(float* x, float* stat, float* avg, int rows, int width, int correction)`. Both `stat` and `avg`
write `rows` elements. Accept correction 0 or 1 only, even for zero rows. A one-element sample
keeps the original mean and produces NaN sample variance.

1. SIMT lane 0 reads the first element `p`. Broadcast by shuffle in one warp or `work[8]`
   and a barrier in multiple warps. The first eight slots hold group sums.
   Compute `d=sum(x-p)/width`, then `v=sum(((x-p)-d)²)/(width-correction)`.
   Write `p+d` and `v` or `sqrt(v)`. Preserve shifted values until the second reduction to
   avoid extra error from a rounded FP32 mean.
2. On A2/A3 perform both shifts with `Adds` in UB. Use `Mul` and `ReduceSum` for squared
   deviations. Two `DataCopyPad` calls each write four bytes. Peak scratch is 32,800 bytes.
   Reread inputs above width 2,048. Neither SIMT nor AIV creates a full square tensor.
   Verify independently with double Welford on the host.
3. Run `cargo test --test gpu -- moments_validate row_tiles`,
   `tools/verify_gpu_rows.py target/debug/csxx --moments-only` and `tools/verify_gpu_mlir.py`.
   Models cover large offsets, constants, tails, bounds and both corrections. Device rounding,
   DMA legality and bandwidth need hardware.

`NormPlan::simt` uses `rows.rs::RowPlan::reduce` within and across warps.
Set `row=blockIdx.x+t*gridDim.x` and `j=lane+h*blockDim.x`. Up to width 2,048, cache at most
eight values per thread for scale, weight and bias. LayerNorm computes the mean, then squared
deviations to avoid subtracting large numbers. Reread long inputs. For residuals write the sum
first and reread only that sum on long rows. Execute shuffles and barriers on all threads.
Guard only accesses with `j<width`.

`norm/vector.rs` starts four UB regions at bytes 0, 8192, 16384 and 24576, followed by 32 scalar
bytes. `aux` holds the residual or centered value until after inverse standard deviation scaling,
then loads weights. Reduce only `valid=min(width-pos,2048)` elements in each tail. Complete shared
statistics across all slices before writing normalized outputs.

`DeviceNorm.csxx` fuses only without backward graphs. Use differentiable operations for training.
When the sum returned by `add_rms_norm` contributes to loss, include that direct gradient edge.
`tools/verify_torchsharp.py --group feature_norms` checks the edge, weight gradients and reduced
precision. MLIR and three models run `verify_norms` for widths including 1, 1536, 2048, 2049
and 4113, checking a leading zero row, tail guards and GM read counts.

**Next steps.** Add `input_dtype, weight_dtype, output_dtype` to `NormPlan`. Count two-byte
DMA for FP16/BF16, widen on load and round once after FP32 statistics and affine operations.
For single-row backward use `r=1/sqrt(mean(u*u)+eps)`, `z=u*r` and `v=dy*weight`.
RMSNorm uses `dx=r*(v-z*mean(v*z))`. Subtract `r*mean(v)` too for LayerNorm.
A second kernel on the same stream reduces `dweight=sum_rows(dy*z)` and `dbias=sum_rows(dy)`
by column. When x and residual are the same source, accumulate both DAG edges. Start with central
differences on small repeated inputs. Measure traffic, registers and peak closure memory at
1×1536 and 128×4096.

### Embedding semantics

`EmbeddingLookup` reads whole rows. With `input=[3,1,1,0,1,3]`, `padding_idx=-1`,
`weight.shape=[4,D]` and `scale_grad_by_freq=true` use divisors `[0,3,3,1,3,0]`.
Zero skips writeback. Frozen tables create no node. Pretrained padding rows may be nonzero,
so retain their forward values. Validate every index before `max_norm` rescales each referenced
row once in place. Do not eliminate this step unconditionally between lookups. Backward reads
only offsets and scales. A later renormalization leaves an earlier lookup valid, but modifying
indices must fail.

Reuse `GatherPlan` on device. Validate int32 IDs before computing `id*D+lane`. CPU indices with
resident weights need only one offset upload. For small batches and large vocabularies, count
frequencies only for present tokens. Sparse gradients still need `indices[nnz]`, `values[nnz,D]`
and optimizer state that distinguishes unmerged from merged duplicates. Run `--group embeddings`
and backpropagate through two results after the second forward renormalizes the table.

## P0 Field registration for custom models

TorchSharp [RegisterComponents](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/NN/Module.cs) discovers child modules and parameters on an instance.
The branch implements the compile-time extension `[CSharpX.VisitFields("Collect")]`.
Callers declare fields and call `RegisterComponents()` without maintaining a name list.

```csharp
class Base {
    [CSharpX.VisitFields("Collect")]
    protected virtual void Visit() {}
    protected void Collect(string name, Base child) { /* Process the child layer */ }
}
class Derived : Base {
    private Base proj = new Base();
    // The compiler synthesizes the following method here
    // protected override void Visit() { base.Visit(); Collect("proj", this.proj); }
}
```

- `src/parser/declarations.rs::method` accepts only the fully qualified attribute and a single
  callback string. Serialize and instantiate `ast::Method.visit_fields` with the AST.
  Reject the attribute on device functions.
- `src/sema/hierarchy.rs::Contracts::collect` invokes `src/sema/field_visitor.rs::synthesize`
  after building the base chain and before merging layouts. Now `Holder<T>.item` has a concrete
  type, so `Contracts::derives` can compare it with the callback's second parameter.
  Collect only nonstatic class-typed fields. Skip properties, constants and arrays.
  The callback decides how to handle nulls.
- Require a parameterless virtual void declaration with an empty body and an accessible
  instance callback `void Collect(string, T)`, overloadable by T. Visit the base before a
  derived type's own matching fields. Inherit the method unchanged if nothing is added.
  Walking the merged payload would register ancestors twice. Reject hiding callbacks or
  replacing generated visitors. Put custom registration in an ordinary wrapper.
- Lower to `Base`, `This`, `Member`, strings and ordinary `Invoke` for existing access checks,
  virtual dispatch and caching. `cargo test --test field_visitor` checks three inheritance
  levels, private fields, specialization, partials, callbacks, incremental field renames
  and invalid declarations.

`tests/gpu/TorchModule.csxx` exercises the complete path. Register declared `Parameter` fields
as parameters. Register ordinary `Tensor` buffers explicitly with `register_buffer`.
Deduplicate `named_parameters` by identity without invoking `Tensor.operator==`.
Preserve all `state_dict` names including both keys for shared weights. `load_state_dict` writes
the original tensors under `no_grad()` to preserve optimizer references.
The initial array-based `foreach (var (name, value) in model.named_parameters())` used a class
with `Deconstruct(out string, out Tensor)`. For closer signatures prioritize
`IEnumerable<(string name, Parameter parameter)>`, `IList<string>` and value tuples.
Test GC roots of nested generics, enumerator disposal and identity across named access,
`Item2` and deconstruction.

### Empty containers and params overloads

`nn.Sequential()` and `nn.Sequential(params Module<Tensor,Tensor>[] modules)` can coexist.
Build normal and expanded candidates in `src/sema/overloads.rs::match_names_ext`.
A normal call supplies an array, including explicit null. An expanded call with zero trailing
arguments produces a non-null empty array. With equal argument types prefer normal form.
Between equivalent expanded forms prefer more declared parameters. Apply this to constructors,
methods, generic methods and indexers.
`python3 tools/verify_compat.py --compiler target/debug/csxx --prefix params_omitted` compares
Roslyn Debug, Release and CSharpX for parameterless overloads, empty arrays, null and extra elements.

## P0 Token selection as an ordered indexed reduction

See argmax_greedy in the [tile-rs decode chapter](https://yijunyu.github.io/ascend-rs-docs/en/print.html).
`TileRowArgMax` and `TileRowArgMin` use `(float* x, long* y, int rows, int columns)`.
`torch.Tensor.argmax` returns Int64 directly. A float index loses precision above 2²⁴.
One input is currently limited to 2³¹−1 elements.

1. Declare signatures in `src/gpu/check.rs` and retain `index_dtype` in
   `src/gpu/tile/rows.rs::recognize`. Require position-matched parameters at compile time.
   Check empty rows, column counts and total element products at launch.
2. `src/gpu/tile/rows/indices.rs` merges `(float value, int index)` using one comparator.
   A valid index beats an empty lane marked -1. NaN wins over numbers. Two NaNs, equal values
   or opposite signed zeros select the smaller index. Reduce columns spaced by blockDim.x
   within a lane. Shuffle value and index separately with the same mask before deciding on
   an update. Keep shuffles out of short-circuit expressions.
3. One warp needs no block barrier. Multiple warps write `values[8]` and `indices[8]`,
   synchronize before reading and synchronize again before the next grid-stride row reuses
   shared memory. A2/A3 distribute rows to AIVs. Stage 1,024 FP32 values at a time in UB,
   read valid values individually and reserve 32 bytes to store an eight-byte index.
   A single long vocabulary row limits parallelism.
4. `src/gpu/tile/mlir.rs` maps `long*` to `memref<?xi64>`. `rows/mlir.rs` uses
   `scf.for iter_args(%best, %at)` as a sequential reference. `cmpf uno` allows only the
   first NaN to replace a number. Subtract the row base before `index_castui`.
5. For `rows ≤ 4 && columns > 16384` try a two-stage plan. Partition columns, store values
   and original columns by `(row, part)` in `float[rows,parts]` and `int[rows,parts]` and
   merge per row with the same comparator on the same stream. Free scratch after kernel two.
   Measure launch cost and p50/p95 versus partition count on a 151,936-column vocabulary.
   Treat this threshold as a starting point. Only hardware data should determine dispatch.

`tools/verify_gpu_rows.py` and `tools/verify_gpu_mlir.py` check 17 widths including 31/32/33,
1023/1024/1025 and 151936. Include repeated maxima, infinities throughout, NaN, signed zero
and tail guards. `tests/gpu/TorchExtrema.csxx` checks zero downloads before token access and
an eight-byte transfer to read one token.

## P0 Rotary position encoding and the KV cache

`src/gpu/tile/rotary.rs` retains channel pairing in a tile instruction. Flatten input as
`[rows / seq, seq, width]` and set `h` to half the width. Pair `i` uses left address
`i + (i / h) * h`, right address plus `h` and table index `i % (seq * h)`, sharing sine
and cosine across batches and heads. Slice the tables at the caller for absolute positions
to avoid computing trigonometric functions per thread. `src/gpu/tile/rotary.mlir` provides executable
reference loops. For nonempty input check `rows % seq == 0`, positive even width and product limits.

- Each SIMT lane loads a, b, c, s before storing `a*c - b*s` and `a*s + b*c`. Require
  identical or disjoint ranges. The host launcher checks byte ranges and pointer wraparound.
  AIV uses seven slots of 1,024 elements totaling 28,672 bytes. Stage two halves and two
  tables and reuse two product slots and one result slot. Transfer only valid tail elements.
- `libraries/TorchSharp/KVCache.csxx` uses `pitch = capacity * D * sizeof(T)`. Append
  `newLength * D * sizeof(T)` bytes per head at `base + oldLength * D * sizeof(T)`.
  Values may use a separate Dv. Validate both sources and destinations before copying
  and reject cross-aliases. Reuse `StorageVersion`, increment the version and set Pending.
  Publish the new length only after both submissions succeed. `DeviceViews.csxx::BorrowAttention`
  keeps the original pitch across heads. `tests/gpu/TorchKV.csxx` checks no readback, gather
  or explicit stream wait after appending. `tools/verify_torchsharp.py --group cache_attention`
  compares multibatch appends of 3, 1, 2 and 5 tokens and cache reuse.
- **Proposed fusion.** Write rotated K directly to the cache. Add `dstOrigin`, `dstHeadStride`
  and `dstElements` to the plan. Check `dstOrigin + (heads - 1) * dstHeadStride + seq * width <= dstElements`
  in checked 64-bit host arithmetic and require `dstHeadStride >= seq * width`. Reject input
  overlap with strided destinations. This could remove a K temporary and a 2D copy.
  Test two batches, gaps between heads, the last legal token and one past capacity.

## P0 Propagate bounded indices across kernels

`token = logits.argmax(-1); embedding(token, table)` can trigger `RequireIndices → EnsureHost`,
waiting for the entire stream even for one token. `Extrema.csxx::ExtremeIndex` records
`StorageVersion.IndexLimit = width` on the device result, proving each value lies in `[0,width)`.
`DeviceIndex.csxx::TryTokenGather` reads resident Int64 indices directly only for a matching
live context, inference without weight renormalization, `width <= rows` and compatible counts
and shapes. `Token16/32/64` copy by storage width. Training still needs backward scatter
metadata. Every alias write must call `Changed()` to clear the proof on shared storage.

For compiler propagation, attach the proposed facts below to SSA values. Key proofs by storage
version because names and shapes cannot establish validity.

```rust
struct IndexRange {
    storage: StorageId,
    version: VersionId,
    exclusive_upper: ValueId,
    producer_stream: StreamId,
}
```

`reshape`, `detach` and subset slices may retain the range. Invalidate on in-place writes,
unknown external calls, escaping writable pointers or missing cross-stream events. At joins
require both paths to prove a bound and use their maximum if necessary.
See the smaller vocabulary and alias writes in `tests/gpu/TorchExtrema.csxx`.

`examples/TorchTransformer` splits one QKV projection into three contiguous views.
`silu_projection(normalized,gateUp.weight)` fuses both projections and SwiGLU, avoiding a
`[1, 2*8960]` FP32 temporary. See [gated projection conditions](gpu-compiler-next.md#single-step-gated-projection).
`tools/verify_gpu_decode.py` checks four tokens and 1,028 logits with independent PyTorch
operators. `--wide` uses D=1536, 12 query heads, two KV heads, head width 128 and intermediate
width 8960. The vocabulary is 257 with reproducible test weights. After initialization the
simulated device uploads only a four-byte first row offset, reads nothing back between four
steps and finally downloads one eight-byte Int64. These counts include explicit scoped transfers only.

## P0 Reproducible native aggregate ABI checks

`tools/verify_cuda_layout.py` compares independent processes. C uses `_Alignof`, `offsetof`
and `sizeof`. CSharpX uses `sizeof(T)`, concrete equivalents of `Align<T>` with one leading
byte and field address differences. For fixed arrays compare first element offsets and full
lengths. The initial 64-bit CUDA 12.6 check covered nine structures, 130 fields and 219 constants.
`cudaDeviceProp` occupies 1,032 bytes with `uuid` at 256, `maxThreadsPerBlock` at 320 and
`maxGridSize` at 336. In the 168-byte `cudaMemcpy3DPeerParms` each device number follows
its pointer. See the [GPU guide](gpu.md#write-a-kernel) for checks requiring only C headers.

Separate memory layout from target argument classification when integrating the checks.
CUDA passes large properties by pointer but may pass a 3D extent by value. A total stack
size check would miss register class errors.

1. Cache `Layout { size, align, offsets, abi_class }` per concrete declaration in
   `src/native_abi.rs`. Include target triple, pointer width, pack, explicit layout, enum
   base, inline array length and all closed type arguments. Check `align_up` and
   `count * stride`, then add tail padding. Retain field declaration order and detect
   cycles in nested value types.
2. Validate `byval`, `sret`, pointers and direct scalars before LLVM generation. Pair C
   tests for implicit result pointers, narrow integer and bool extension and over-aligned
   slots on Linux AArch64, Linux x64 and arm64 macOS. Follow `tests/gpu/cuda_devices.c` and
   `tests/gpu/cuda_volume.c` with sentinels above 4 GiB, distinct source and destination
   ordinals and a non-null stream. Layout agreement alone cannot verify execution.
3. `cudaGetDeviceProperties` requests the v2 symbol. For another CUDART version match
   headers to symbols before selecting a descriptor. An older struct may be too small.
   Ascend reads 64-bit values by [CANN 9.2 property ID](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/25-02_Enumerations.md). Check sign and high bits when
   narrowing. This mapping excludes host NUMA node IDs. A2/A3 report 801 for warp properties.
   Do not advertise the simulator's 32 lanes as hardware capability.
4. Retain `(srcDevice, dstDevice, srcPtr, dstPtr, stream)` through scheduling. Permission
   in the reverse direction cannot replace a forward query. Key future permission caches
   by context generation and invalidate on disable, reset, external FFI and concurrent changes.
   Hold both allocations until the relevant work on both devices completes.

## P0 Virtual properties and assignment expressions

For `System.IO.BinaryReader.BaseStream` and model properties,
`src/parser/declarations.rs::computed_property` keeps `Dispatch` per accessor. Named class
properties support explicit getters and setters, abstract declarations and sealed overrides.
Ordinary automatic properties retain field layout. Indexers bind separately.

- `src/sema/hierarchy.rs::accessor_dispatch` traces an accessor found on the static type
  to its ancestor slot. For `Middle x = new Leaf(); x.Amount` dispatch by runtime type.
  Only syntactic `base.Amount` calls the parent directly. An interface conversion, upcast
  this and base may share HIR `AsInterface`. Preserve the `A::Base` marker through selection.
- `src/sema.rs::try_property_setter` captures the receiver before the right operand.
  Simple assignment invokes only the setter. `src/sema/indexers.rs::store_accessor` handles
  compound assignments, prefix and postfix updates and reference `??=`. Evaluate receiver,
  indices, old value and right side once each. Postfix returns the old value. Write structs
  through a saved address. Virtual wrappers may exceed the source definition table, so use
  `definitions.get(id)` when checking indexers.
- `tests/compatibility/match/virtual_accessors.csxx` checks three inheritance levels, static
  properties, structs, protected setters and order. `tests/objects.rs` covers abstract base
  access, missing implementations, mismatched result types and sealed overrides.

## P0 Binary streams and weights

`src/stdlib.rs::append` includes `stdlib/BinaryIO.csxx` only when `System.IO.BinaryReader`
or `BinaryWriter` is used, enabling Stream, Encoding, BitConverter and BinaryPrimitives.
Native programs have no .NET runtime dependency. `Stream.ReadExactly` must tolerate partial
reads. Throw `EndOfStreamException` only when bytes remain and `Read` returns zero.

- `Read7BitEncodedInt` permits 0 through 15 in byte five. The Int64 variant permits 0 or 1
  in byte ten. Preserve negative two's complement values. Separately reject negative tensor
  dimensions and counts in TorchSharp.
- Prefix strings with the actual UTF-8 byte count. Check remaining length on seekable streams
  and grow by chunks on others to avoid large allocations from corrupt headers. Encoding
  currently supports only UTF-8. `leaveOpen` controls ownership. Reuse fixed-width buffers
  and convert floats via `BitConverter` to preserve NaN payloads and negative zero.
- `tests/compatibility/match/binary_io.csxx` compares hexadecimal bytes, multibyte strings
  and truncated input with .NET 10. `tests/streams.rs` also reads one byte per call and checks
  oversized lengths, premature EOF and file ownership under GC stress.

### Raw byte copies and offsets above 2 GiB

`stdlib/Buffer.csxx` relies on array type inference. Standard `Buffer.BlockCopy`, `GetByte`,
`SetByte` and `ByteLength` cover one- and two-dimensional primitive arrays. `BlockCopy64`
extends chunked tensor IO to signed 64-bit byte offsets with int lengths and Half/BFloat16
support. Standard five-argument `BlockCopy` with int offsets still follows .NET primitive
restrictions, excluding Half and general structs.

1. `src/sema/library.rs::buffer_array` checks the concrete element after substitution, including
   enums, native integers and floats. An unmanaged type need not be a primitive scalar.
   Pass the result as a constant. Throw ArgumentException for invalid arrays and prohibit
   raw writes to arrays containing references.
2. `runtime/csxx.c::primitive_bytes` checks layout and stride, resolves task proxies and
   checks byte pool ownership. Compute `(int64_t)length * stride`. Reject negatives and
   guard against addition overflow with `offset > capacity - count` before any write.
   `move_storage` uses memmove on ordinary arrays and atomic bytes on shared arrays.
   Copy backward for overlapping higher destinations in one physical array.
   Atomicity does not extend to the entire range.
3. Mark throwing calls in `src/llvm/library.rs` and `src/llvm/gc.rs`. Reject them in
   `src/sema/freestanding.rs` without managed array support. `shared.rs` loads i8 and tests
   nonzero for bool. After `SetByte(..., 2)` a boolean read returns true and `GetByte` still
   returns 2. `trunc i8 2 to i1` would incorrectly return false.
4. Compare `buffer_blit` with Roslyn. `tests/streams.rs` covers 64-bit overflow, raw
   reduced-precision round trips and both directions for returned pool buffers.
   Negative large-offset cases require no large allocations.

## P0 Generic extensions preserve derived module types

`this T module` previously failed with CSXX1002. Start with the `generic_extension` probe.
The variable below must retain `Linear`. Evaluate `model` once even with explicit generics,
optional parameters and named arguments together.

```csharp
using TorchSharp;
using static TorchSharp.torch;
var model = nn.Linear(16, 32);
TorchSharp.Modules.Linear same = model.to(CUDA, float16, non_blocking: true).cpu();
```

1. Add `extension` with `serde(default)` to `Method` in `src/ast.rs`. Keep the static signature
   and receiver at position zero without synthesizing an instance method.
   In `src/parser/declarations.rs` check the first parameter's `this` in `method_parameters_inner`.
   Require a top-level nongeneric static class. Reject optional, duplicate, misplaced, interface
   and constructor receivers.
2. In `src/namespaces.rs` map methods to declaring classes after qualification.
   `Resolver::extension_groups` separates local declarations and imports per namespace level.
   `using static` allows `obj.F()` and excludes bare `F(obj)`. Multiple classes imported by
   `using` compete as one group. `Type.F(obj)` keeps the static path.
3. In `src/functional/expressions.rs`, `call` temporarily inserts `default(receiver_type)` as
   argument zero to infer `m` in `model.Apply(m => m.Kind())`. Restore the source call before
   binding. `src/sema/extensions.rs` tries instances before extension groups. Roll back locals,
   `out` variables and stack budgets on failure. Stop within a group for ambiguity or
   `generics::Required` and rebind after specialization.
4. `src/sema/overloads.rs` filters out ordinary static methods with the same name and passes
   the evaluated HIR receiver as `Argument::Scalar`. Reuse inference, constraints, `params`,
   named arguments, defaults and reordering. Argument zero accepts identity or supported
   implicit reference conversions only. An ordinary `int -> long` conversion cannot make
   `this long` applicable to int.

Run `cargo test --test objects -- extension` and `python3 tools/verify_compat.py --prefix extension`.
`tests/compatibility/match/extension.csxx` compares 15 outputs with Roslyn alongside 13 negative
cases. See P1.5 in the [implementation notes](gpu-compiler-next.md) for `this ref T` and `this in T`. For deeply
nested calls, count groups, binding attempts and cloned locals per site before replacing
`Checker::clone` with transactional rollback of local tables, scopes, escape analysis and stack budgets.

## P0 Operators in an inheritance chain

`Parameter : Tensor` originally failed on `p * p` with CSXX2007 because `operator_candidate`
in `src/sema/overloads.rs` searched only each operand's declared class. Walk
`self.contracts.chain(owner)` independently for each operand and collect the first level
with applicable declarations. Deduplicate by function ID and stop even when the other operand
already contributed that declaration. Then apply conversion ranking. If `Parameter * double`
applies to `Parameter * 3`, a base `Tensor * int` must not displace it. Continue upward when
a derived class has only inapplicable operators. `inherited_operators` checks unary and binary
operators, asymmetric inheritance depths and single evaluation of both sides. The rule applies
to all classes inheriting user operators.

## P0 Avoid rechecking all of TorchSharp for each specialization

At `2a34ac4`, `csxx check` on `examples/TorchTransformer` took 16 semantic rounds for closed
methods and unused template constraints. `Required` interrupts a function and requests another
round. Earlier rounds rebound successful bodies and even cold misses incurred cloning, position
normalization and serialization per body.

These Apple Silicon wall-clock medians in milliseconds compare baseline `df89c5f` with
specialization scheduling and lazy fingerprints. Both used `cargo build --release --locked`
on identical inputs. Alternate five ordinary checks and three GPU checks per compiler.
GPU checks generate and validate device source only.

| Command | Cold before → after | One-line edit before → after | Bodies reused after edit |
|---|---:|---:|---:|
| `check` | 950 → 444 | 829 → 334 | 2257 / 2258 |
| `gpu check --backend nvidia` | 1203 → 560 | 1057 → 448 | 2870 / 2871 |
| `gpu check --backend ascend-a2` | 1241 → 576 | 1112 → 440 | 2913 / 2914 |

```sh
python3 tools/benchmark_gpu_frontend.py target/release/csxx --baseline /path/to/previous/csxx --repeat 5
python3 tools/benchmark_gpu_frontend.py target/release/csxx --backend ascend-a2 --json
CSXX_BUILD_TRACE=1 target/release/csxx check examples/TorchTransformer
cargo test --test frontend_cache -- specialization_probes
```

1. Allocate `sema::Discovery` outside the `src/generics/infer.rs::Expansion::bind` loop.
   Scope it to one instantiation pass. Use independent state for template witnesses.
   Record signature hints for first-round successful bindings.
2. Once `src/sema.rs::check_round` builds layouts, inheritance, constraints and dispatch
   tables, `src/sema/discovery.rs` prioritizes functions interrupted by `Required` and new
   instances. Restart immediately on new requests. Leave ordinary speculative errors for
   full checking in original source order. With no new requests, bind everything and generate
   HIR. Never reuse function IDs, vtable IDs, local slots or HIR across rounds. A scheduling
   hash collision may delay discovery but cannot admit invalid code.
3. `src/sema/incremental.rs::Bodies` computes method keys in `prepare`. `lookup` uses those
   ordered keys and fingerprints a body only for a potential hit. In a complete round `save`
   computes missing fingerprints and serializes `SavedEntry<&Function>` directly. Loading
   `SavedEntry<Function>` uses the same disk representation. Incomplete rounds never write entries.
4. In `specialization` traces, `checked` counts bodies tried, `total` counts eligible bodies
   and `requests` counts new specializations. The ordinary run's 14 probes checked 221 bodies
   and deferred 31,646 repeated bindings, excluding full rounds. Compare cold, warm, body edits,
   signature changes, disabled caches and invalid unused constraints. Require identical LLVM IR
   with caching and `--no-cache`.

## P0 Cache boundaries for GPU host checks

Previously `gpu check` used `snapshot.analyze` even for unchanged projects. Generic device
entries bound the host before `build` and again for LLVM emission.

1. `src/gpu.rs::execute` validates device code before generating launchers.
   `Snapshot::load_with_generated` identifies host source, runtime, bindings and defines.
   Add to `cache::key` the GPU schema version, full device key covering emitted code,
   backend and CUDA architecture, original kernel source and length-prefixed specialization list.
   The 16 hexadecimal filename characters only locate the library.
2. `src/frontend.rs` adds `check_using` and `product_using` for a one-shot host callback skipped
   on a hit. `src/gpu/specialize.rs::analyze_host` checks `requested_types` during the same
   generic analysis and returns optimized HIR. Missing specializations must preclude a success record.
3. `cargo test --test gpu -- gpu_host_cache generic_entries generic_host` covers reuse, disabling
   caches, device and architecture changes, edits, missing variants, invalid hosts and one host
   lowering per cold build. Across three interleaved comparisons against `a14702d`, unchanged
   `gpu check` medians dropped from 399.9 to 15.3 ms for NVIDIA and 410.0 to 15.4 ms for
   Ascend A2. One device semantic pass remains.

## P0 Generic array type patterns

In the `array_pattern` probe, specialization at `T = int` made `if (data is float[] f)`
look statically incompatible. The original checker rejected the source even for the unmatched path.

- `src/functional/expressions.rs::open_pattern` recognizes source patterns over `T[]` and
  open scalar inputs. Retain provenance and infer subsequent `Capture` expressions against
  the target. Keep concrete `int[]` to `uint[]` assignment and `int[] is float[] f` invalid.
- `src/sema.rs::array_pattern` decides value-array compatibility after specialization.
  Matching arrays must be non-null. For mismatches `is` yields false and `as` yields null.
  `Sequence` evaluates the source exactly once. CLR allows aliasing between certain signed
  and unsigned arrays of equal width. Width alone cannot allow `float[]` with `int[]` or
  `bool[]` with `byte[]`. Full enum array equivalence and reference covariance remain open.
- In `tests/compatibility/match/array_extension.csxx` read `byte[] {255}` through `as sbyte[]`
  as -1. Writing -2 must expose 254 in the original array. Tensor factories compare `typeof(T)`
  before selecting storage to preserve signedness.

## Address aliases and asynchronous access

`runtime/gpu/Memory.csxx` handles `cudaPointerGetAttributes`, `cudaMallocManaged` and host
registration. Carry these facts into future memory access descriptors.

| Input | Compile-time information | Runtime check |
|---|---|---|
| `cudaHostRegister(p,n,flags)` | External owner, permissions and size expression | Pair registration and unregistration. Check the last event before user disposal. |
| `cudaHostGetDevicePointer(out q,p,0)` | `q` and `p` share allocation and offset in different spaces. | Pass the device alias to Ascend kernels and the host address to copies. |
| `cudaMemcpy3DAsync(ref desc,s)` | Source read and destination write ranges and stream | Validate 3D ends and cross-stream events before submitting the first slice. |

1. Keep `out cudaPointerAttributes` indirect in `src/llvm/ffi.rs::classify_type`.
   Fields `type,device` occupy four bytes each and addresses occupy eight each.
   Retain enum width. Verify with
   `python3 tools/verify_cuda_layout.py target/debug/csxx --cuda-include "$CUDA_HOME/include"`.
2. Preserve allocation ID, byte offset, valid size and access mode. `p != q` cannot prove
   disjointness. Use `noalias` only across distinct allocations or proven disjoint subranges.
   Be conservative for opaque pointers and unbounded `nint` arithmetic.
3. `VolumeRegion` checks `(z + depth - 1) * pitch * ysize + (y + height - 1) * pitch + x + width`
   from the root with overflow checks before each operation. Forming `base + z * stride`
   first can make a slice past the end look like external storage.
   `tests/gpu/MemoryGuards.csxx` tests an address exactly at the allocation end.
4. Run `CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" cargo test --test gpu -- memory_ ascend_ffi pitched_rows_`.
   `tests/gpu/ascend_abi.c` forces different host and device addresses and injects registration,
   query, unregistration and free failures. Keep failed unregistrations retryable. After
   successful unregistration retry only the failed free. See [CANN host memory](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/11-02_host_memory_management.md).

### Extension methods sharing names with LINQ

`array_pattern` also exposed an earlier binding problem. A file declared
`static float First<T>(this T[] data)` without importing `System.Linq`. Namespace resolution
retained `Qualifier::Extension` but `src/functional/expressions.rs::call` rewrote `x.First()`
as a built-in query before user overload resolution and reported CSXX2026.

1. Extract `receiver_arguments` for extension inference. Insert a type-only `Default(Some(ty))`
   at position zero and remove it before binding. Evaluate the receiver once.
2. Inspect file imports in `source_query`. Without LINQ, bind visible user extensions directly.
   With both present, `src/functional/arguments.rs::speculate` clones variable state, uses
   a private closure list and halves the nested speculation budget. Filter by declaration
   level and argument types. Try built-in `First(v => v > 1)` only if no local overload applies.
3. In `select_context` check receiver conversions even with lambdas to prevent
   `Select(this float[], Func<float,int>)` from capturing `int[].Select(...)`.
   Explicit `Enumerable.First(x)` continues to call static LINQ.
4. Run `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix linq_` and
   `cargo test --test objects --test functional --test linq_collections`.
   `linq_extension` and `linq_shadow` compare 16 outputs with .NET 10. They do not establish
   diagnostic parity for equivalent candidates from two imported namespaces.

## P0 Local pointer arrays for native batch calls

`nint* outputs = stackalloc nint[3];` together with `ulong* sizes` and `int* attributes`
prepares native batch query arguments. The old checker accepted only `Span<T>` and reported
CSXX2029. Port these paths together.

1. In `src/sema.rs`, `S::Local` shares `Checker::stack_bytes` across explicit `T*` and both
   span types. `src/sema/spans.rs` requires unsafe context, matching reference-free elements,
   nonnegative constant length and allocation outside loops. `src/functional/expressions.rs`
   passes the expected pointer type to generic and lambda result inference.
2. `src/llvm/ffi.rs::stack_stride` shares the FFI layout function, borrowing a lookup instead
   of copying the struct table. For sequential `struct P { public byte tag; public long value; }`
   the stride is 16 bytes, despite nine bytes of fields. `stackalloc P[1024]` exactly reaches
   the 16 KiB site limit. Reject 1025. All pointer and span sites in a method share a 32 KiB
   and 64-site budget.
3. `src/llvm/spans.rs::stack_bytes` emits entry-block `alloca [N x T]` with zeroing at use.
   Return addresses for pointers and four-field descriptors for spans.
   `src/proof/engine.rs` models lengths only for spans.
4. `src/sema/pointers.rs::collect_origins` tracks stack addresses, aliases, arithmetic and
   possible forwarding. Conservatively reject `return Next(p);`. This cannot bound all
   `nint` casts, external calls or async DMA lifetimes. `src/sema/spans/prefix.rs::outline`
   must inspect async programs with pointers alone. The previous early return based on
   span presence in `layouts` could let a stack allocation into a coroutine and trigger a
   backend assertion.
5. Run `cargo test --test writable_views -- pointer_stackalloc` and
   `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix stack_pointer`.
   Expect CSXX2028 for `unsafe { int* p = stackalloc int[1]; p[0] = 3; } await Task.Delay(1);`.
   Variable sizes, inline initializers and pointer inference from `var` remain unsupported.

## Unified memory by-value ABI and enum conversion

- See [CUDA 12.6 memory management](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY.html), [aclrtMemManagedLocation](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/runtimeapi/aclcppdevg_03_2170.html) and [CANN enumerations](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/25-02_Enumerations.md).
  By-value `cudaMemLocation` contains consecutive `int` fields `type,id`.
  `aclrtPtrAttributes.location` uses `id,type`. Keep the layouts distinct.
- Map `cudaMemAdvise` values 1–6 to CANN 0–5. For `cudaMemRangeGetAttributes` pass 1/2/3
  unchanged, convert 5/6 to 4/5 and return 801 for reserved attributes 4/7/8.
  Use a temporary array to preserve original numbers. Validate sizes before calling.
  `AccessedBy` returns one or more 32-bit integers. Other attributes write exactly four bytes.
- `tests/gpu/ManagedPages.csxx` checks that two bytes starting at 4095 span two reference pages.
  It covers the intersection over 8,193 bytes, device 0, host -1, empty -2 and no partial results
  for invalid sizes. `tests/gpu/cuda_memory.c` and `tests/gpu/ascend_abi.c` use byte counts
  beyond 32 bits and independently check locations, streams and attribute order.
  Run `cargo test --test gpu -- managed_ memory_ ascend_ffi`. CPU page size is a model parameter.
  The CANN [prefetch API](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/runtimeapi/aclcppdevg_03_2192.html) requires multiples of 2 MiB. Keep the requested range and never
  extend it into adjacent allocations.

### GPU private arrays and address spaces

The `gpu_stack` probe declares `int* p = stackalloc int[2];` per logical thread.
`src/gpu/emit/body.rs::expr` lowers `StackBytes(N)` to an independent scalar array or
a typed null pointer for length zero. Exclude it from shared storage and the outer AIV loop.

- `src/gpu/check.rs::check_calls` checks recursion and records leaf-to-caller order only
  for modules with private allocations. On A2/A3 `src/gpu/emit.rs::signature` generates a
  separate template parameter per helper pointer. Define helpers before calls because
  pointer return types are deduced. Entries retain `volatile __gm__ T*`. CPU, NVIDIA
  and native SIMT need no template expansion here.
- `pointer_type` preserves origins on aliases, `p + i`, helper returns and compound assignment
  temporaries. In `p[i++] += Read(q,2)` capture the address, read the prior value and then
  evaluate the right side. Use only types and placeholders in `decltype` to avoid duplicating
  increments or other effects.
- `cargo test --test gpu private_arrays_` compiles `tests/gpu/aiv_scratch.cpp`. Clang
  `address_space(1)` turns a private pointer passed to a global parameter into a compile error.
  The model runs generated serial loops and checks 1,027 values and guards. Check NVIDIA
  compilation with `tools/verify_gpu_ptx.py`. Ascend stack overflow, instruction count and
  memory costs need separate tests.
- Next, represent `Global / Shared / Private` explicitly in HIR. Collect parameter constraints
  from call sites and require compatible joins. Diagnose both origins and join expressions.
  Validate spaces before inlining atomics and async copies. Full interprocedural diagnostics
  and a common report of per-target local memory use remain open.

## P0 Nullable enums and axis zero overloads

`sum(0)` exposed distinct compiler and library problems.
Compare `tests/compatibility/match/reduce_overload.csxx` and [C# member preference rules](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/expressions#12643-better-function-member).

```csharp
enum Kind : sbyte { Byte, Float32 }
int sum(Kind? type = null) => 1;
int sum(long dim, bool keepdim = false, Kind? type = null) => 2;
```

- The baseline reported CSXX2008 when `0` converted to both `Kind?` and `long`.
  Roslyn 5.9 returned 1 in this specific example and 2 for `sum(0L)` or `sum(1)`.
  `src/sema/overloads.rs::better` compares conversions per argument first. For a tie between
  normal forms prefer the candidate requiring no default arguments. When both omit arguments,
  fewer omissions alone cannot decide. `tests/overloads.rs` checks that CSXX2008 case.
  `src/functional/arguments.rs::better_context` applies the same preliminary test to lambdas.
- Supply `sum(int dim, ...)` and `torch.sum(Tensor,int dim,...)` in the library so zero matches
  an exact dimension type. Retain `long` axes, `ScalarType? type` and `sum(type: int64)`.
  Keep torch-specific enum names out of the compiler.
- Run `cargo test --test overloads --test inference --test functional`. Filter
  `tools/verify_compat.py` by `optional_preference` and `reduce_overload` for 11 outputs
  and both optimization levels. `tests/gpu/TorchAxes.csxx` checks output rank on axis zero.

## P0 Named tuples and multiple TorchSharp results

In `src/parser.rs`, `tuple_type` and `tuple_expression` handle declarations and initializers.
`src/tuples.rs` encodes names as type-local markers. Templates distinguish arity only.
`src/namespaces.rs` resolves each position recursively and registers required templates.
During closure conversion `src/functional/expressions.rs` rewrites `.indexes` to `.Item2`
according to the static receiver. Bind `nameof` separately to preserve display names.
`src/generics/rewrite.rs` strips aliases before instantiation. `src/generics/infer.rs`
normalizes inference and duplicate signatures the same way. See [C# tuple types](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/types#8311-tuple-types).

Reuse struct layout, reference bitmaps and writable fields for `(Tensor,Tensor)`.
`src/sema/interfaces.rs::convert` saves the whole source once before field conversions.
`src/sema/choices.rs::compare_tuples` evaluates both complete operands before short-circuiting
ordered element comparisons. `DeconstructValue` in `src/sema/objects.rs` still uses LLVM
`extractvalue`. Raw memory equality would change NaN, overload and mixed type behavior.
Compare 37 output lines from two Roslyn programs in Debug and Release with `CSXX_GC_STRESS=1`.

## P0 Scalar math on Ascend A2/A3

`src/gpu/check.rs::check_calls` propagates `aiv_math` from leaves by bound function ID.
`src/gpu/emit.rs::device` includes `runtime/gpu/aiv_math.hpp` only where ordinary kernels
need it. Pure tiles emit vector code directly. Before iterating over logical coordinates,
`aiv_grid` creates one `TPipe` and one `TBuf<VECCALC>`. Use 32 bytes each for input and output.
`GpuLane` carries the buffer address. `src/gpu/emit/body.rs` treats these calls as effectful
to preserve nested evaluation order. Serial reuse requires partitioning before multiple
logical threads can run concurrently on one AIV.

`log1pf` compensates for rounding in `1+x`. `expm1f` avoids subtraction near zero.
IEEE-754 bit operations distinguish ties to even, ties away from zero and signed zeros.
`cargo test --test gpu -- aiv_math` extracts emitted AIV functions and models Exp, Ln, Sqrt,
Erf, Erfc, Tanh, Sin and Cos with standard math. Compare 20,225 input pairs and 27 results.
This covers generation, domain boundaries and outer formulas. Verify actual CANN precision,
pipeline timing and subnormal behavior separately.

`floorf`, `ceilf` and `truncf` use `csxx_aiv_directed`. Return FP32 values of magnitude at
least 2²³ unchanged. Nonzero magnitudes below one map to signed zero or ±1 by direction
and sign. Otherwise derive the lowest integer bit and fractional mask from the exponent.
Check signs against C++. `Rounding.csxx` implements `round(decimals)` by rounding the scaled
value to working precision before testing ties to even. [CUDA roundf](https://docs.nvidia.com/cuda/cuda-math-api/cuda_math_api/group__CUDA__MATH__SINGLE.html) gives 3 for `2.5f`
where TorchSharp expects 2. Fast-math rewriting `x / factor` to `x * (1/factor)` can also
shift half-integer boundaries.

### Advanced math workspace and GELU

`src/gpu/check.rs::Sync.aiv_advanced` propagates by logical OR over every call edge.
Add a second `TBuf<VECCALC>` only for ordinary scalar entries reaching one of the five
advanced functions. Reserve 32 KiB and pass `LocalTensor<uint8_t>`.
For pure tiles, `src/gpu/tile.rs::MapPlan::allocate` numbers values, shares common expressions
and computes last uses. Reuse slots only if `end < id` to protect same-instruction inputs.
`scratch_bytes` includes `math_scratch_bytes`. The exact GELU example uses five FP32 slots
of width 512, totaling `5 × 512 × 4 + 32768 = 43008` bytes. Both SIMT and AIV read
`TileLoad(x)` once despite two source occurrences.

Without an external profile the static budget applies and `gpu plan` reports
`ascend_math_profile: null`. The [host probe](../tools/probe_ascend_math.cpp) and [profile reader and width selection](../src/gpu/tiling.rs)
are implemented. See [workspace queries](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/ascendcopapi/docs/en/api/SIMD-API/advanced_api/math_compute/Erf_api/GetErfMaxMinTmpSize.md), [advanced math tiling](https://www.hiascend.com/en-sg/document/detail/en/canncommercial/850/API/ascendcopapi/atlasascendc_api_07_0611.html) and
[platform initialization](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_1039.html).

On Linux use headers, libraries and a C++ ABI matching the installed CANN binaries.
Replace `Ascend910B1` and `9.2.0` below with the deployed model and toolchain version.
Paths and link dependencies vary. Prefer tiling, platform and graph from the same SDK.

```sh
mkdir -p target
c++ -std=c++17 tools/probe_ascend_math.cpp -I"$ASCEND_HOME_PATH/include" \
  -L"$ASCEND_HOME_PATH/lib64" -ltiling_api -lplatform -lgraph -o target/probe_ascend_math
target/probe_ascend_math Ascend910B1 9.2.0 > target/a2-math.json
csxx gpu plan examples/TorchMatmul --backend ascend-a2 --ascend-math-profile target/a2-math.json
csxx gpu check examples/TorchMatmul --backend ascend-a2 --ascend-math-profile target/a2-math.json
csxx gpu run examples/TorchMatmul --backend ascend-a2 --ascend-math-profile target/a2-math.json --release
```

The probe passes `ge::Shape({valid}), sizeof(float), false` for Erf, Erfc, Sin, Cos and Tanh.
CANN's final references are max then min. JSON `ops.Erf[valid-1]` stores `[minBytes,maxBytes]`.
Cover every tail length 1 through 512. Validate schema, version, architecture, type and ranges.
Compute prefix maxima rounded up to 32 bytes. Share workspace serially using the maximum need
of participating operations. Try recommended sizes for widths 512, 256, 128 and 64 first.
If none fits, take the widest fitting the minimum. Scalar entries use length-one requirements
from reachable operations plus 64 bytes. Reject requirements above 64 KiB. Include the profile
fingerprint in generated code, plans and cache keys.

`ascend-a2` and `ascend-a3` share dav-2201 code generation. Generate a separate profile per
deployment since the compiler has no hardware connection to check model or version.
`cargo test --test gpu -- cann_math_profile` compiles the probe with controlled C++ doubles
for nonmonotonic tails, width choice, scalar propagation and invalid input. The real CANN SDK
remains untested.

`python3 tools/verify_gpu_rows.py target/debug/csxx --activation-only` executes AIV and two
SIMT models over nine expressions and 12 lengths, checking aliases and read counts.
`tools/verify_gpu_mlir.py` applies `convert-math-to-libm` before `convert-math-to-llvm` and
links `-lm`. Reversing them on LLVM 22 expands `log1p` and `expm1` prematurely into ordinary
logarithms and exponentials with cancellation error. See P0.33 in the implementation notes.

## VQ distance and row sums of squares

[TorchVq](../examples/TorchVq/Program.csxx) follows [tile-rs case 7](https://yijunyu.github.io/ascend-rs-docs/en/print.html) with N=32, K=32 and D=64.
The [distance plan](../src/gpu/tile/distance.rs) decomposes squared distance into `X @ C.T`, two `TileRowSumSquares`
calls and `TileL2Finish`. The final step overwrites the product and clamps negative roundoff.
Reuse the device argmin's `IndexLimit` for direct gather, making six submissions total.
The example requires no downloads, packs or synchronization from input placement until
vector retrieval. Measure ACLNN, SIMT and vector pipelines separately on hardware.

`TileL2Distance` compares each vector pair directly to avoid cancellation at high dynamic
range. SIMT assigns one pair per warp. AIV stages 1,024 FP32 elements at a time in 12,320 bytes.
Both forms limit each tensor to `int.MaxValue` elements. Check factors using division before
forming the three-dimensional product. Inputs may alias. Keep output disjoint from both.
MLIR checks memref capacity too. The direct kernel returns zero for `D=0`.
An empty batch needs no valid address.

`cdist(p=2)` records one backward edge. Use `W = where(D == 0, 0, G / D)` and
`dX = X * rowsum(W) - W @ C`. Swap operands and transpose for `dC`.
Apply `SumTo` over original batch axes. For squared distance use `W = 2 * G`.
This avoids a four-dimensional difference matrix but backward can still lose precision
for nearby large features. Other orders materialize differences and could tile by center.
`vector_norm(ord=inf)` shares gradients among ties. `cdist(p=inf)` gives each tied coordinate
the full gradient. At order zero, vector norm produces no gradient and cdist returns a zero tensor.

Run `cargo test --test gpu -- distance_tiles_check`,
`python3 tools/verify_gpu_rows.py target/debug/csxx --distance-only` and
`python3 tools/verify_torchsharp.py target/debug/csxx --group distances --group vector_norms`.

## A common index map for convolution windows

[tile-rs case 8](https://yijunyu.github.io/ascend-rs-docs/en/print.html) views `[B,L,C]` as `[B*L,C]`.
[TorchConv](../examples/TorchConv/Program.csxx) uses B=4, L=8 and Cin=Cout=64 with `x.transpose(1,2)` and `[O,C,1]` weights.
The [dispatcher](../libraries/TorchSharp/Convolution.csxx) moves channels last for a unit kernel, unit stride, no padding, groups=1
and channel stride one. When this recovers the original dense layout, `reshape` only changes
metadata. `weight.reshape(O,C).t()` goes directly to `TileMatmulT`. After placing inputs,
the bias-free example requires one submission, zero packs, downloads and synchronizations.
Channel-first pointwise convolution also skips unfolding through `weight @ x`.

### General convolution and backward

- [WindowPlan](../libraries/TorchSharp/WindowPlan.csxx) stores input I, output P, kernel K, stride S, dilation D and padding A/B per
  spatial axis. With `E=(K-1)*D+1`, forward uses `P=floor((I+A+B-E)/S)+1` and transpose uses
  `I=(P-1)*S+E-A-B+output_padding`. `Same` requires S=1 with `A=floor((E-1)/2)`.
  An extra position goes at the end, allowing asymmetric padding for even kernels.
  Explicit `output_size` lies between the minimum and minimum plus S minus one per dimension.
  See [Conv2d](https://docs.pytorch.org/docs/2.14/generated/torch.nn.Conv2d.html) and [ConvTranspose2d](https://docs.pytorch.org/docs/2.14/generated/torch.nn.ConvTranspose2d.html).
- `src/gpu/records.rs` flattens six ints per `Kernels.WindowAxis`. Pass three groups, using
  length one and zero padding for absent axes. Prove nonnegative sums and products fit int
  with host long arithmetic. Pass K, S and D by value to avoid shape-specific recompilation.
- Map `i=p*S+k*D-A`. `Unfold16/32` writes zero out of bounds and copies bits otherwise.
  `Fold32/Half/BFloat` assigns one input pixel per thread. Iterate kernel coordinates in
  lexicographic order. Accumulate a column only for nonnegative `v=i+A-k*D` with `v%S==0`
  and `v/S<P`. Write once per pixel to avoid atomic contention. Reuse this path for
  transposed convolution and input gradients.
- `GradNode.Window` captures parameters. `Unfold` backward calls `Fold` and vice versa.
  Mutate module stride and padding after forward to test snapshot independence.
  `MatrixGradient` and `SumTo` handle grouped matrix products and bias broadcasts.
  Nonzero border modes route gradients through `index_select` to source pixels.

### Next compiler changes

1. Add a window load node to `src/gpu/tile.rs` with explicit strides, kernel coordinates and
   bounds. Keep `B,G,Cg*K,P` as a logical column view. Materialize `Unfold` only where required
   by consumers or unknown calls. In an adjacent matrix K loop compute `k=depth%K` and
   `c=depth/K`. Zero out-of-bounds shared loads on NVIDIA and 950 while all threads reach barriers.
2. On A2/A3 load contiguous P spans. For S=1 split into left zeros, contiguous GM transfer
   and right zeros. Give the UB planner the accumulator and both input lifetimes.
   Keep `Unfold + ACLNN` for general S and D. Distinguish physical span from valid element
   count. Require complete cooperative groups for synchronous matrix instructions.
3. Add `(base,batchStride,groupStride,rowStride)` for grouped weights with batchStride=0
   broadcasting. Ordinary grouped convolution currently materializes columns and submits
   multiple products. Compare peak bytes, physical launches and latency for 1×1, 3×3,
   depthwise separable and empty batches.
4. Run `window_columns`, `border_padding`, `convolutions` and `convolution_layers` in
   `tools/verify_torchsharp.py`. `tests/gpu/TorchConv.csxx` checks 14 rejection cases and
   upload, download and synchronization counts between two window operations.
   Device checks and simulation cannot verify hardware throughput or CANN compatibility.

## CUDA array arguments and metadata

The [array API](../runtime/gpu/Arrays.csxx) and [portable implementation](../runtime/gpu/PortableArrays.csxx) follow
[CUDA 12.6 memory management](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY.html). `cudaChannelFormatDesc` occupies 20 bytes and `cudaExtent`
24. Neither fits one machine word. `tests/gpu/cuda_arrays.c` uses width `0x100000007` and
the ninth stack argument to check transfer direction and stream handles. Compare with the SDK.

```sh
python3 tools/verify_cuda_layout.py target/debug/csxx --cuda-include "$CUDA_HOME/include"
CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" cargo test --test gpu -- array_ volume_ ascend_ffi
```

1. One- and two-dimensional APIs use byte widths. For 3D transfers involving an array,
   multiply only array-side X and the common width by element bytes. Check
   `count <= limit - origin` before scaling. Linear X remains in bytes. Two arrays must
   have equal element widths.
2. `ArrayAllocation` records device, base, level count and users. Expose a unique nint ID.
   `Acquire` increments users under lock. Access stable addresses outside the lock and
   release in `finally`. Mark `Closing` before freeing and unlink only after successful
   synchronization and reclamation. Clear `Closing` on failure for retry.
   `tests/gpu/ascend_abi.c` returns 977, then 978, then permits release.
3. For texture instructions preserve resource kind and result type in `src/gpu/check.rs`.
   Avoid passing nint handles as Ascend global pointers. Resolve a level view on the host
   and pass base, row and slice pitch, channel width, addressing mode and normalization
   by value. Reject unsupported filtering during binding. Start with RGBA8 point samples
   at negative coordinates, just past the right edge and nonzero mip levels. Check lifetime
   across graph replay.

## INT8 weights and projections

See [tile-rs kernels 28 and 29](https://yijunyu.github.io/ascend-rs-docs/en/print.html) and `examples/TorchInt8` with `[32,128]` and `[32,64]`.
Store weights as `sbyte` in TorchSharp `[N,K]` order. K=64 and N=32 require 2,048 bytes,
or 2,176 including one FP32 scale per output channel. Forward avoids a full FP32 weight copy.

1. Inspect `TileQuantizeWeights` and `TileDequantLinear` in `src/gpu/check.rs` and
   `src/gpu/tile/quantized.rs::QuantizedPlan::recognize`. IR distinguishes `float*` from
   `sbyte*`. Since `memref<?xi8>` lacks signedness, use `arith.sitofp` for negative values.
   Before storing, implement nearest-even rounding of clipped magnitudes with `arith`
   for platforms without C23 `roundevenf`. Reduce `max(abs(w))` over finite values only.
   Use scale one without a positive peak. Otherwise floor the scale at the FP32 minimum normal.
   Validate dimensions and bound products by division. Keep output byte ranges disjoint from inputs.
2. In `src/gpu/tile/quantized/linear_simt.hpp` each group of 32 threads handles one
   `(m/4,n)` task. Four accumulators share one decode. Allow partial final groups. Expect
   `ceil(M/4)*N*K` weight bytes before accounting for cache reuse.
   A2/A3 `linear_aiv.hpp` uses three FP32 regions, one FP16, one INT8 and 32 scalar bytes
   totaling 15,392 bytes at width 1,024. Follow the [Ascend C Cast table](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0073.html) for INT8 →
   FP16 → FP32. All signed bytes are exactly representable. Scale weights before multiplying
   inputs to avoid overflow from large integer products.
3. Consider replacing scalar `GetValue/SetValue` in `pack_aiv.hpp` with vectors.
   The current implementation uses 5,152 bytes and reads GM once for K≤1024.
   Mask nonfinite values to zero before `Abs` and `ReduceMax`. After finding the row peak
   divide, round to nearest even and saturate. Premature half conversion can merge FP32
   values on opposite sides of a tie. Test `nextafter(0.5f,1)`, `nextafter(1.5f,1)`, their
   negatives, NaN, both infinities, K=0/1023/1024/1025 and partial groups of four rows.
   Keep scalar rounding until hardware validation.
4. `QuantizedLinear.csxx::DequantGradient` computes `dX = G @ (codes * scale)` and
   `dS = sum((G.T @ X) * codes, dim=1)`. A typed transposed tile could reduce `dS` by block
   without an `N*K` float intermediate. Retain `SaveAuxiliary(weights)` version checking
   and differentiability for higher gradients.

```sh
cargo test --test gpu -- quantized_tiles
cargo test --test torchsharp -- packed_int8
python3 tools/verify_gpu_rows.py target/debug/csxx --quantized-only
python3 tools/verify_gpu_mlir.py target/debug/csxx --llvm-bin "$LLVM_BIN"
```

## Affine quantization constants, rounding and aliases

`libraries/TorchSharp/Quantization.csxx` follows [TorchSharp static calls](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/torch.PointwiseOps.cs) and
[Tensor methods](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Tensor.cs). Five kernels in `DeviceAffine.csxx` share by-value `Kernels.AffineMap`.
For per-tensor arguments `channels == 0` permits a null `parameters` pointer.
For per-channel arguments entry `(i / stride) % channels` stores FP32 scale, reciprocal
and zero point. `int_repr()` returns an independent copy. Only the internal read-only weight
path borrows integer storage.

- **Floating point.** For `x=1.55f`, `s=0.1f` and `z=141`, FP32 `roundEven(x*(1/s))+z`
  gives 157 while `roundEven(x/s)+z` gives 156. Add integer zero points after nearest-even
  rounding and floating channel zero points before it. Disable LLVM `arcp` and `reassoc` on
  this chain. Check both sides of half-integers before fusing floating bias into FMA.
  `fake_quantize` computes its inclusive gradient mask before clipping to distinguish
  saturation from exact boundaries.
- **Aliasing.** `QuantizedViews.csxx` keeps logical channels and physical addresses separate.
  `narrow` slices parameters, `permute` moves the logical axis and `select` on an integer
  zero-point channel yields one scale. Map scalar reads by original address and rebuild
  dense coordinates after `clone`. `Tensor.version.Kind` identifies the payload and public
  `dtype` the quantized type. Never turn the writable `int_repr` copy into an alias.
- **Parameters.** For a device producer, consider a read-only `AffineParameters` snapshot
  keyed by `(storage, version, axis, length, stream)` and copied on first use on the current
  stream. Defer reading until metadata access, transfer or an explicit host path.
  Construction currently reads channel parameters once and later launches upload them again.
  Compare `scope.UploadBytes`, `scope.StreamSynchronizations` and bytes live before and after
  outer scope disposal. Cross-stream caching needs producer and final consumer events
  as well as version checks.

```sh
cargo test --test torchsharp -- affine_quantization
python3 tools/verify_torchsharp.py target/debug/csxx --group affine_quantization --backend native
python3 tools/verify_torchsharp.py target/debug/csxx --group affine_quantization --backend cpu --scoped --device CUDA
```

## Random state, thread heaps and memory ordering

See [Generator.csxx](../libraries/TorchSharp/Generator.csxx), [RandomSampling.csxx](../libraries/TorchSharp/RandomSampling.csxx) and [named axes](../libraries/TorchSharp/NamedDimensions.csxx).
The references are [CPUGeneratorImpl](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/CPUGeneratorImpl.cpp) and [CPU distributions](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/cpu/DistributionTemplates.h).
Equivalent CSharpX calls should consume the same CPU random sequence on each backend.
Native CUDA Philox offsets, capture replay and asynchronous device filling are separate work.

1. Store only values in process defaults. `[InlineArray(624)] struct Words` occupies 2,496 bytes
   directly inside static `Engine`. A static `uint[]` might be dereferenced from a different
   `Task.Run` heap. Callers own explicit generators' `Local` state. `Default` creates a new
   wrapper per read. `Dispose` marks only that wrapper. Never merge two reads of `Generator.Default`.
2. Load the cursor only after `Interlocked.CompareExchange(ref gate,1,0)` succeeds. Publish
   all state including the Box–Muller spare with `Interlocked.Exchange(ref gate,0)` on exit.
   A dedicated lock can lower to `cmpxchg ... acquire monotonic` and
   `atomicrmw xchg ... release`. Keep stronger general `Interlocked` semantics. Release on
   exceptions. `DrawWords` allocates a buffer before locking, requests all words for one
   call together, then converts and uploads after unlocking. Parallelize only the mapping
   phase. Multiple lock acquisitions could interleave subsequences from one call.
3. Serialize explicitly as little-endian `long[632]` with `Buffer.BlockCopy64`. Never copy
   `Engine` directly. Slot 0 holds all 64 seed bits. Slot 1 has high 32 bits equal to 1 and
   low bits initially 1 or `625-position`. Slot 2 ranges from 0 through 624. Slots 3–626
   store one MT word in each lower half. Slots 628 and 630 hold the double spare and valid
   flag. Slot 631 reserves the single-precision cache. Deep-copy state and validate it fully
   before locking to replace the generator. Failures must preserve the current stream.
4. FP32 `rand` takes 24 low bits. FP64 takes 53 low bits from two adjacent words.
   Small or noncontiguous normal fills consume four words per pair and cache a spare.
   For contiguous `n>=16` a partial tail overwrites the final 16 outputs. When `n%16!=0`,
   FP32 consumes `n+16` words, FP64 `2*(n+16)` and FP16/BF16 `floor(n/16)*16+16`.
   Check `n=17` and the following `rand` to catch cursor errors hidden by sample tolerances.
5. Optimize nonescaping `DrawWords` first. Prove only the current distribution reads the
   `uint[]` and transform groups of 16. For a partial FP32/FP64 tail skip the extra `n%16`
   samples before the last group. Keep cursor operations inside `Enter/Leave`.
   A GPU counter RNG should have a separate `(seed, subsequence, offset, count)` version
   and replay tests. Retain the 5,056-byte CPU deserializer.

Run `cargo test --test torchsharp generator`, [TorchGenerator](../tests/gpu/TorchGenerator.csxx) and
`tools/verify_torchsharp.py ... --group generator_sequences`. Two workers drawing 4,097 values
each must match the two serial draws in either order. Final states must agree byte for byte.

## Token selection and verification in tile-rs cases 31–33

Compare `sample_top_p_tile`, `speculative_decode_tile` and `mtp_draft_head_tile` in the
[public guide](https://yijunyu.github.io/ascend-rs-docs/en/print.html). Start at [TorchSampling](../examples/TorchSampling/Program.csxx), then inspect argument checks in [Sampling.csxx](../libraries/TorchSharp/Sampling.csxx),
launches in [DeviceSampling.csxx](../libraries/TorchSharp/DeviceSampling.csxx) and [Kernels.csxx](../libraries/TorchSharp/Kernels.csxx). Three optimizations belong in the compiler.

### 1. Prove that fixed private arrays admit scalar replacement

For `V<=256`, `SampleTopP` uses 32 SIMT threads per row, each holding eight values and eight
indices. Logical position is `slot*32+lane`. For a sorting span `span` and `gap>=32` the partner
is in the same thread at `slot^(gap/32)`. Otherwise use `__shfl_xor_sync`. The run direction and
whether this position is lower in its pair select the earlier or later item. Invalid ID -1
must follow all valid items, including masked negative infinity.

[emit/body.rs](../src/gpu/emit/body.rs) lowers `B::StackBytes` to fixed local arrays. First collect pointer escapes
and all subscripts in HIR. For `capacity<=8` loops with only `slot` or `slot^constant` accesses,
specialize `slots=1/2/4/8`, unroll constant `span, gap, slot` loops and select by uniform `width`.
Keep `v0..v7` and `id0..id7` in SSA and swap with `select`. For `gap<32` all threads must execute
the same shuffle count. Never move a shuffle into lane-dependent control.

A2/A3 distribute SampleTopP rows across AIVs with block DMA. Each row still needs two arrays
of 256 entries totaling 2,048 bytes. Exclude these from the eight-slot strategy.
SampleOrdered retains its scalar path. Inspect PTX `ld.local/st.local` and ptxas register
and spill counts. Source `stackalloc` alone cannot establish final memory placement.

### 2. Preserve numerical and alias boundaries in ordered scans

Wide vocabularies reuse `OrderColumns` in [DeviceRanking](../libraries/TorchSharp/DeviceRanking.csxx). Inputs occupy slots 0 and 1.
Double buffers occupy slots 2 and 3. After the final swap use the current buffer as
`int32 order` and the other as `float32 cdf`, each `rows*V*4` bytes.
Same-stream order avoids readback. Across streams wait for the last reader before reusing a
buffer for CDF. SIMT uses shuffle scans within segments and compensated accumulation between
segments with `part=v-e, next=sum+part, e=(next-sum)-part`. Prohibit `reassoc`, `fast` or
simplification of `e`. After the row writes, synchronize before two binary searches.
Find the shortest prefix with `cdf>=p*total` and then the first `cdf>u*cdf[last]` within it.

Reproduce with `V=4097`, element `i` equal to `((i*31)%53-26)/8`, temperature 0.75, `p=1`
and `u=0.993f`. Naive AIV accumulation gave 502.88040 versus 502.87548 in double precision.
This shifted ID 2767 to 2714. The fix returns 2767. Cover negative infinity masks, ties,
255/256/257 columns, 151,936 columns and nonzero row offsets.

### 3. Separate index range facts from storage lifetime

`VerifyDraft` checks `0<=draft[row]<V` before narrowing to int and reading the target probability.
Invalid IDs select a valid argmax. Both selection kernels guarantee `[0,V)`, allowing
`StorageVersion.IndexLimit` to skip a later CPU embedding scan. Clear this proof on any alias
write. `mtp_draft_head` uses batched multiplication with four zero left offsets and right
offset `i*D*V`. Backward sums contributions for the left side.

On growth, [DisposeScope](../libraries/TorchSharp/DisposeScope.csxx) attaches still-referenced slots to the frame's `RetiredScratch`.
At least double capacity so total retired capacity is smaller than current capacity.
Count retired slots in `DeviceScratchBytes` and its peak. Reclaim at existing same-stream
synchronization or scope exit. On memory exhaustion wait, then retry with exact required
capacity. Preserve other errors. Handle CANN [207001](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/910/acce/dvpp/aclpythondevg_01_0911.html) separately from CUDA 2.
Counters only establish the absence of explicit stream waits. Vendor `malloc/free` may
synchronize internally, so use a device profiler for performance. See [TorchSampling](../tests/gpu/TorchSampling.csxx).

## torch.Size, broadcasting and coordinate views

Common [Size.cs](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Size.cs) calls rely on value-type indexers, tuple conversions and enumeration.
`libraries/TorchSharp/Size.csxx` uses ordinary structs and operators. Copy `long[]` on
construction. Copying a `Size` preserves array identity and `==` compares that identity.
`Size.Empty` represents a scalar through a thread-local empty array. `numel()` returns 1.
`zeros`, `ones`, `empty`, `rand` and `randn` accept Size. Keep `isImplicit` for `expand`
although the gradient graph lacks a JIT implicit expansion marker.

- `broadcast_shapes` merges from the last axis, combining 0 and 1 to 0.
  `broadcast_tensors` returns `IList<Tensor>` with Count and indexing. See
  [collection interfaces](gpu-compiler-next.md#p084-generic-list-interfaces-and-array-views). `ReadOnlySpan<Tensor>` containing managed references remains open.
- `unflatten` infers -1 on the original axis and checks it independently even when another
  axis is empty. Support negative axes and reject duplicate names when replacing a named
  axis. `nn.Unflatten` works in Sequential. Splitting shares reshape strides and view backward.
- In `Grid.csxx`, `meshgrid` makes views over scalars or vectors. xy mode swaps only the first
  two positions. `cartesian_prod` uses ij order, flattens coordinates by row and stacks columns.
  Both reuse axis indices without float conversion. Test Int64 values above 2⁵³.
- `tests/gpu/TorchSize.csxx` covers integers, tuples, arrays, Span, named axes and failures.
  `tools/verify_torchsharp.py --group shapes_and_grids` compared 19 tensors and 397 values
  with PyTorch 2.14, including noncontiguous inputs, strides and gradients.
  Both native and simulated device CPU paths matched every value.

## CUDA device control and CANN 9.2 call order

Similarly named [CUDA 12.6](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html) and [CANN 9.2 device management](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/04_device_management.md) functions have different
ABIs. In `runtime/gpu/DeviceControl.csxx` move device to the first position for the Ascend
counterpart of `cudaDeviceGetPCIBusId(buffer,len,device)`. In the reverse lookup move
`out int device` from first to last. The reverse lookup accepts a complete 12-character PCI
address. `cudaGetDeviceProperties` retains other fields for non-PCIe topologies. Dedicated
queries preserve original errors.

1. Map `cudaDeviceGetLimit(out ulong value,int limit)` to
   `aclrtDeviceGetLimit(int kind,out ulong value)`. Translate `cudaLimitStackSize=0` to 0
   and `cudaLimitPrintfFifoSize=1` to 4. CANN value 1 denotes the SIMT divergence stack.
2. `Cuda.StartAscend` configures after successful aclInit and before first device selection.
   Reconfiguring in the same process may leave active devices unchanged. Never reset silently
   because that can invalidate streams, events and memory. CUDA sets limits on the current
   context after device selection. A2/A3 per-core SIMD settings cannot express a per-thread
   SIMT stack.
3. `tests/gpu/ascend_abi.c` checks initialization failure reference counts, order, 64-bit
   outputs, BDF variants and missing PCI. `tests/gpu/cuda_devices.c` compares 12.6 prototypes.
   At this stage `tools/verify_cuda_layout.py` covered 15 structures, 153 fields and 308 constants.
4. In SDK probing distinguish a missing symbol from one unsupported on the model.
   Consider recording `EntryPoint`, target SDK, minimum version and optional status in the
   FFI manifest and running separate link-only tests on 9.2 and earlier releases. Cache loader
   results before checking capability bits so an optional query fails only at the call site.
   Current direct linking requires the vendor library to provide all referenced symbols.
