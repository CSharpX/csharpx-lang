# Systems architecture plan (0.37–1.0)

This plan defines the engineering path from CSharpX `0.36.0-beta.1` to Rust-grade systems capability across releases `0.37` through `1.0`. Every milestone preserves one hard constraint: **100% standard C# 14/15 source affinity**.

## Design principles and C# syntax invariant

CSharpX will not introduce foreign keywords, explicit lifetime sigils such as `'a`, or non-C# macro syntax. Every low-level guarantee must be expressed through standard C# 11–15 syntax, attributes, and BCL types that remain valid to parse with Roslyn and verify against the differential suite in [verify_compat.py](../tools/verify_compat.py):

| Systems capability | Standard C# syntax / API surface | Compiler mechanism |
| --- | --- | --- |
| Zero-cost value polymorphism | `struct : IInterface`, `where T : struct, IInterface`, `static abstract` members | Generic monomorphization and direct static LLVM calls; fat-pointer vtables for existential interfaces |
| Stack sum types & no-GC errors | `Option<T>`, `Result<T, TError>`, `[StructLayout(LayoutKind.Explicit)]`, `switch` | Overlapped tagged-union layout with exhaustive match checking (`CSXX2036`) |
| Safe borrowed views | `Span<T>`, `ReadOnlySpan<T>`, `ref struct`, `scoped` | Two-level `ref-safe-to-escape` analysis without named lifetimes |
| Deterministic linear RAII | `using`, `[MustDispose]`, `NativeBuffer<T>.Move()` | Definite-disposal and move-state dataflow (`CSXX2034`, `CSXX2035`) |
| Bare-metal layout & SIMD | `[InlineArray(N)]`, `unsafe fixed`, `Volatile`, `Vector128<T>` / `Vector256<T>` | Zero-`libc` runtime split, LLVM layout/alignment attributes, and direct SIMD intrinsics |
| Zero-allocation async & concurrency | `ValueTask`, `IAsyncEnumerable<T>`, `Task.RunScoped`, `ImmutableArray<T>` | Caller-frame coroutine fusion and compile-time sendability checks |
| Extensible metaprogramming | `<SourceGenerator>` C# & WASI generators, `[JsonSerializable]` `JsonSerializerContext`, pure `const` helpers | Deterministic `.csxx` and `wasm32-wasip1` generators emitting SHA-256-cached `.g.csxx` sources |

See [C# source compatibility](compatibility.md) and [memory profiles](memory.md) for the `0.37` implementation status. All Phase 1, Phase 2, and Phase 3 language/runtime deliverables — along with Phase 4's order-independent HIR body cache, `.csxxlib` bitcode bundles, `--lto` / `--pgo-*` / `--sanitize`, `csxx fuzz`, LSP semantic tokens/inlay hints/code actions, and `csxx prove` struct/span/kernel verification — are implemented and verified in `0.37.0-beta.1`.

## Phase 1 (0.37–0.38): Zero-cost value polymorphism, stack sum types and linear RAII

### 1. Value-type interfaces and `O(1)` dispatch
- Extend [generics.rs](../src/generics.rs) and [interfaces.rs](../src/sema/interfaces.rs) so `struct`, `readonly struct`, and `record struct` declarations can implement interfaces.
- Monomorphize constrained generic calls (`where T : struct, IInterface`) to direct static LLVM calls with zero heap allocation or boxing.
- Support C# 11 `static abstract` and `static virtual` interface members to enable generic math, parsers, and allocators without runtime reflection.
- Replace linear `O(K)` concrete-tag dispatch chains with `O(1)` fat-pointer `{ ptr data, ptr vtable }` dispatch tables for non-devirtualized interface calls.

### 2. Zero-allocation stack sum types
- Add `Option<T>` and `Result<T, TError>` in `System`, lowered via overlapped `[StructLayout(LayoutKind.Explicit)]` union storage with no heap allocation.
- Enforce exhaustive `switch` expressions and statements over sum types and closed hierarchies with diagnostic `CSXX2036`.
- Close the error-handling gap in [freestanding.rs](../src/sema/freestanding.rs) and [freestanding.c](../runtime/freestanding.c) so `--no-gc` programs propagate typed failures cleanly without `try`/`catch` or process abort.

### 3. Generalized `Span<T>`, `ref struct`, and `scoped` borrows
- Generalize `Span<T>` and `ReadOnlySpan<T>` beyond the eight built-in scalars to arbitrary `T : struct` values.
- Support user-defined `ref struct` types containing span fields and the C# 11 `scoped` modifier.
- Upgrade [spans.rs](../src/sema/spans.rs) to implement Roslyn's two-level `ref-safe-to-escape` analysis, enabling safe span-returning methods while rejecting dangling returns and `await` escapes with zero lifetime annotations.

### 4. Compile-time linear RAII for native resources
- Extend definite-assignment tracking in [flow.rs](../src/sema/flow.rs) to track `[MustDispose]` value types and [NativeBuffer.csxx](../stdlib/NativeBuffer.csxx) ownership states across branches and returns.
- Emit `CSXX2034` for unconsumed or undisposed linear handles and `CSXX2035` for use-after-`Move()`.
- Elide runtime generational slot lookups in [native_mem.c](../runtime/native_mem.c) on paths statically proven to have a single live owner.

## Phase 2 (0.39–0.40): True bare-metal kernel profile, hardware layout and SIMD

### 1. Zero-`libc` hardware runtime
- Split [freestanding.c](../runtime/freestanding.c) into a hosted `--no-gc` layer and a pure zero-`libc` hardware core selected by `<RuntimeProfile>Kernel</RuntimeProfile>` or `--bare-metal`.
- Remove mandatory dependencies on `malloc`, `stdio`, and OS thread libraries from the kernel core; expose only freestanding integer, memory, and trap primitives.
- Add bare-metal and firmware triples such as `aarch64-unknown-none` and `x86_64-unknown-uefi` in [target.rs](../src/target.rs) with configurable linker scripts (`--linker-script`).

### 2. Exact hardware layout, volatile I/O, and allocators
- Support standard C# 12 `[InlineArray(N)]` and `unsafe fixed` inline buffers inside structs.
- Complete `[StructLayout(LayoutKind.Explicit, Pack = ..., Size = ...)]` and `[FieldOffset]` lowering directly onto LLVM struct alignment and padding rules.
- Add `[LinkerSection("...")]`, `Volatile.Read` / `Volatile.Write`, pluggable `NativeMemory.SetAllocator`, and custom `[PanicHandler]` hooks for embedded and kernel entry points.

### 3. Hardware SIMD intrinsics
- Add `System.Runtime.Intrinsics` types (`Vector128<T>`, `Vector256<T>`) and platform namespaces (`Sse2`, `Avx2`, `AdvSimd`).
- Lower operations directly to LLVM vector IR instructions with target-feature gating (`--cpu` / target triple) and safe scalar fallbacks.

## Phase 3 (0.41–0.42): Zero-allocation async, zero-copy concurrency and source generators

### 1. Inline async state machines and async streams
- Add `ValueTask` and `ValueTask<T>` to eliminate task-object allocations on synchronous fast paths.
- Fuse non-escaping coroutine frames into caller stack storage inside [coroutines.rs](../src/llvm/coroutines.rs) where lifetimes are statically bounded.
- Add `IAsyncEnumerable<T>`, `await foreach`, and iterator `yield return` lowering.

### 2. Compile-time sendability and zero-copy worker transfer
- Generalize `O(1)` ownership transfer (`Move()`) in [tasks.rs](../src/sema/tasks.rs) from `NativeBuffer<T>` to `NativeArena`, `ImmutableArray<T>`, `FrozenDictionary<TKey, TValue>`, and `[MustDispose]` linear structs.
- Add structured `Task.RunScoped` execution that allows zero-copy `ReadOnlyMemory<T>` borrows across pooled workers without copying buffers between isolated heaps.

### 3. Zero-CLR C# Source Generators
- Support `<SourceGenerator Include="..." />` items pointing to `.csxx` source generators or deterministic `wasm32-wasip1` modules invoked during `csxx build`.
- Pass AST and symbol JSON on stdin to generators and emit SHA-256-cached `obj/generated/*.g.csxx` source files into the compilation graph.
- Provide `[JsonSerializable(typeof(T))]` `JsonSerializerContext` code generation alongside user-extensible source generators for JSON, SQL, CLI parsing, and RPC bindings.
- Add compile-time evaluation for pure `const` helper expressions.

## Phase 4 (0.43–1.0): Separate module compilation, zero-cost unwinding, sanitizers and proofs

### 1. Modular frontend, parallel backend, and LTO
- Replace Tree-sitter reparsing edge cases in [parser.rs](../src/parser.rs) with a fault-tolerant, hand-written C# 14/15 recursive-descent parser.
- Evolve [cache.rs](../src/cache.rs) toward fine-grained, Salsa-style query invalidation decoupled from declaration order.
- Introduce separate `.csxxlib` LLVM bitcode compilation units with parallel codegen, ThinLTO, and PGO in [tools.rs](../src/tools.rs).

### 2. Zero-cost unwinding and stack maps
- Migrate [exceptions.rs](../src/llvm/exceptions.rs) from per-call `pending_exception` branches to DWARF (Unix) and SEH (Windows) unwind tables so happy paths execute zero exception-check instructions.
- Replace explicit shadow-stack frame stores in [gc.rs](../src/llvm/gc.rs) with LLVM stack maps for `Managed` mode.

### 3. Sanitizers, fuzzing, LSP, ecosystem, and formal proofs
- Expose first-class `csxx build --sanitize=address|thread|undefined` and `csxx fuzz` (libFuzzer integration).
- Add LSP semantic tokens, inlay hints, and quick-fix code actions to the [VS Code extension and LSP server](../editors/vscode/README.md).
- Publish a signed central `.csxxpkg` registry index, enable publisher code signing for release SDKs, and complete the independent onboarding evaluations in [first-use-trials.md](first-use-trials.md).
- Extend `csxx prove` in [proof/mod.rs](../src/proof/mod.rs) to verify `struct` invariants, `Span<T>` bounds and non-aliasing properties, and bare-metal `Kernel` binary images.

## Milestone matrix and acceptance gates

| Release | Key deliverables | Status & acceptance gates |
| --- | --- | --- |
| `0.37` | Phase 1–3 complete (`struct : IInterface`, `static abstract`, `O(1)` fat-pointer vtables, `Option<T>`/`Result<T, TError>`, generalized `Span<T>`/`ref struct`/`scoped`, `[MustDispose]` linear RAII, zero-`libc` `Kernel --bare-metal`, `[InlineArray]`/`[FieldOffset]`/`Volatile`, `Vector128`/`Vector256` SIMD, `ValueTask<T>`, `yield` & `IAsyncEnumerable<T>`, `NativeArena`, `ImmutableArray<T>`, `Task.RunScoped`, `<SourceGenerator>`, `JsonSerializerContext`), plus >8 MiB HTTP streaming, `.csxxlib`, ThinLTO/PGO, `--sanitize`, `csxx fuzz`, LSP semantic tokens/inlay hints/code actions, and `struct`/`Span<T>`/`--bare-metal` Z3 proofs | **Shipped in `0.37.0-beta.1`** — Verified across unit, integration, LSP, Roslyn differential, and Z3/Lean suites |
| `0.38`–`0.42` | Hardening & ecosystem libraries built on the `0.37` systems foundation (`FrozenDictionary<TKey, TValue>`, additional ARM/x86 SIMD families, broader source-generator packages, Lean 4 mechanized linear ownership models) | Differential benchmarks, Lean 4 ownership proofs, and multi-OS soak runs |
| `0.43`–`1.0` | Hand-written fault-tolerant C# parser, DWARF/SEH zero-cost exception unwinding, LLVM stack maps for `Managed` mode, signed central `.csxxpkg` registry, and publisher code signing | Signed releases; `first-use-trials.md` completed; zero-overhead unwind & stack-map suites green |
