# CSharpX language and compiler design

This document describes the 0.1 prototype and the decisions that guide its development. For build instructions and examples, see the [getting-started guide](../README.md).

## Goals and scope

CSharpX uses the spelling, operators, statements and class declarations of [C# 14](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-versioning). Source files use the `.csxx` extension. Project settings live in `.csxxproj`. The compiler accepts a subset of regular C# source files. We evaluate syntax, program behavior and library compatibility separately.

The Rust compiler produces native executables without the .NET SDK, CLR, CIL, a JIT or a background service. Generated programs use the system C library for output, error reporting and process termination. A single build produces a host executable and leaves the LLVM IR available for inspection.

## Compilation pipeline

```mermaid
flowchart TD
  P[".csxxproj"] --> F["Discover .csxx files"]
  F --> T["Parse with Tree-sitter C#"]
  T --> A["AST with source locations"]
  A --> H["Resolve names and type-check"]
  H --> I["Typed HIR"]
  I --> L["LLVM IR"]
  L --> O["Optimize and generate machine code with Clang and LLVM"]
  O --> B["Link the native executable"]
```

1. The [project loader](../src/project.rs) reads a limited XML schema and sorts source paths for deterministic processing. Passing a single source file bypasses project discovery. Project files cannot execute scripts.
2. The [parser](../src/parser.rs) uses the Rust bindings for [tree-sitter-c-sharp](https://github.com/tree-sitter/tree-sitter-c-sharp). It rejects missing tokens, error recovery nodes, invalid uses of reserved words and unsupported constructs. It builds an [abstract syntax tree](../src/ast.rs) with file, line and column information. Nesting deeper than 128 levels produces a diagnostic. For ambiguous expressions such as `(x) + y * z`, the parser can reparse the input in memory up to twice while preserving byte offsets. This keeps operator precedence intact when the grammar initially interprets a parenthesized identifier as a cast.
3. [Semantic analysis](../src/sema.rs) collects class and static method signatures across all files before binding parameters, locals and calls. It checks entry points, visibility, types, scope and return paths. The [typed high-level intermediate representation (HIR)](../src/hir.rs) assigns function indices and local slots within each build. It represents widening conversions, assignments, side effects and control flow explicitly. `csxx check` stops here.
4. The [code generator](../src/llvm.rs) emits [LLVM IR](https://llvm.org/docs/LangRef.html) directly. It allocates mutable locals in the entry block so LLVM can promote them to static single assignment (SSA) values. Branches and `phi` nodes implement short-circuit evaluation. Loop conditions, updates and exits use separate control-flow targets. `csxx emit-ir` prints the resulting text.
5. The [build driver](../src/tools.rs) invokes [Clang](https://clang.llvm.org/docs/CommandGuide/clang.html) with `-x ir` for the host target. It uses `-O0` by default and `-O2` for `--release`. The driver stages the executable in a temporary directory and replaces the previous binary only after linking succeeds. The generated `.ll` file is a build artifact. The executable runs independently of it.

## Implementation choices

| Approach | Strength | Decision |
| --- | --- | --- |
| Rust, Tree-sitter and LLVM | Reuse an existing grammar and optimizer while controlling types, data layout, calling conventions and diagnostics | Adopted. CSharpX implements name binding, language semantics and runtime behavior. |
| C++ and the LLVM C++ API | Full access to LLVM internals and custom optimization passes | Textual IR keeps the prototype inspectable and limits coupling to a particular LLVM build. |
| [Inkwell](https://github.com/TheDan64/inkwell) or `llvm-sys` | Construct and verify LLVM modules inside the Rust process | Measure process startup and serialization costs first. If they become a bottleneck, the emitter can change while retaining the HIR. |
| [Roslyn](https://learn.microsoft.com/en-us/dotnet/csharp/roslyn-sdk/compiler-api-model) | Mature C# binding, overload resolution, diagnostics and editor services | Useful as a reference for compatibility tests. The production toolchain stays independent of .NET. |
| [.NET Native AOT](https://learn.microsoft.com/en-us/dotnet/core/deploying/native-aot/) and [bflat](https://github.com/bflattened/bflat) | Native deployment with access to the .NET ecosystem | Both compile through IL. The CSharpX pipeline goes directly from typed HIR to LLVM IR. |
| [Unity Burst](https://docs.unity3d.com/Packages/com.unity.burst@1.8/manual/index.html) | LLVM optimization for a constrained C# subset | Its approach to limiting and measuring hot code is useful. The compiler has no Unity dependency or IL stage. |
| Transpilation to Rust or C | Prototype features with existing compilers | Aliasing, evaluation order and overflow still require explicit handling. Direct IR emission gives CSharpX control over behavior and diagnostics. |
| [Cranelift](https://cranelift.dev/) | Fast code generation for development builds | Revisit a second backend if incremental build measurements justify the maintenance cost. |

## Language rules in 0.1

### Programs and methods

A program has one entry point. It can use top-level statements in one file or a single parameterless `static void Main()` or `static int Main()`. Combining the two forms is an error.

Classes group static methods. A method without an access modifier is private to its class. A `public` or `internal` method is accessible from other files in the project. Method overloading is unsupported.

### Values and control flow

| CSharpX type | LLVM type | Use |
| --- | --- | --- |
| `bool` | `i1` | Conditions and Boolean operations |
| `int` | `i32` | Signed 32-bit integers |
| `long` | `i64` | Signed 64-bit integers |
| `void` | `void` | Methods without a return value |

Declare and initialize one local at a time. `var` infers the type from the initializer. Widening an `int` to a `long` sign-extends the value.

Operands evaluate from left to right. The operators `&&` and `||` short-circuit. In a `for` loop, `continue` runs the update expression before testing the condition again. In a `while` loop, it jumps directly to the condition.

[Integer literals](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/lexical-structure) and [expressions](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/expressions) follow C# rules within the supported subset. Constant arithmetic checks for overflow. At runtime, addition, subtraction and multiplication wrap at the operand width. Shift counts use the low five bits for `int` and the low six for `long`.

Constant division by zero is a compile-time error. Runtime division and remainder guard against a zero divisor and the minimum signed value divided by `-1`. These checks avoid [undefined behavior in LLVM](https://llvm.org/docs/LangRef.html#sdiv-instruction). A failed check writes a diagnostic to standard error and terminates the process. The prototype has no exception handlers.

### Output and diagnostics

The compiler recognizes `Console.WriteLine` as a built-in operation. It encodes string literals as read-only UTF-8 constants and rejects embedded NUL characters. Numeric output uses fixed `printf` format strings. User text goes to `puts` as data.

Diagnostics in the `CSXX1xxx` range cover invalid or unsupported syntax. The `CSXX2xxx` range covers name resolution, types and control flow. The driver reports project and toolchain errors separately.

### Compatibility limits

The prototype rejects some valid C# programs. Examples include declarations with multiple variables, uninitialized locals, overloaded methods and methods whose only return path depends on recognizing an infinite loop. Contextual identifiers may require escaping, as in `@await`. Type names such as `System`, `Console` and `var` are reserved in this subset. When the compiler accepts invalid input or rejects a supported program, add the smallest reproducer to the regression suite.

In `.csxxproj`, `Sdk="CSharpX.Sdk"` identifies the project format. The only supported `LangVersion` is `14.0`. The project loader runs independently of MSBuild and does not load NuGet packages or .NET assemblies.

## Memory and ABI

Fixed-width scalar values and read-only text constants require no language-level heap allocator or garbage collector. Rust's ownership checks apply to the compiler implementation. CSharpX programs need their own memory semantics. LLVM supplies [interfaces for garbage collection](https://llvm.org/docs/GarbageCollection.html) and leaves the collection policy to the language implementation.

The next memory features under consideration are value types with defined layouts, arrays and views scoped to their owners. Reference types require decisions about shared mutation, object identity, cycles, root tracking, exception unwinding and synchronization. The goal is to preserve observable C# aliasing behavior. We will evaluate tracing collection for objects with shared identity and stack allocation or allocation elimination for values that provably do not escape.

The current external interface uses the 64-bit Unix C ABI. The executable exports `main` and can call `puts`, `printf`, `write` and `exit`. Internal function indices have no ABI stability guarantee. Initial foreign function support should cover fixed-width integers, structures with explicit layouts and pointer-length pairs. Each platform needs tests for alignment and calling conventions. Windows support also requires runtime, output and linker integration.

## Measuring performance

Run `python3 benchmarks/compare.py`. The [benchmark](../benchmarks/compare.py) builds the CSharpX and Rust programs, then counts primes up to one million using the same trial division algorithm. Each executable runs three warm-ups and 20 timed trials in alternating order. Every run must print `78498`. The script reports median and range from process startup through exit, including output and excluding compilation. It uses Clang `-O2` and rustc `-C opt-level=2`.

This workload exercises integer loops, branches and remainders. Future measurements should cover runtime input, function calls, contiguous memory, text processing, allocation pressure and I/O. Validate equal results before comparing timings. Record the CPU, compiler versions, target instruction set, safety checks, peak memory, binary size and full and incremental build times.

## Roadmap

| Stage | Deliverables | Verification |
| --- | --- | --- |
| 0.1 prototype | Rust driver, templates, both entry point forms, scalars, control flow, direct LLVM emission, formatting and CI | Positive and negative cases, debug and release outputs and exit codes, native dependency inspection and reproducible Rust comparisons |
| Language core | Namespaces, overloading, more numeric types, structures, arrays and bounds checks | C# compatibility cases, precise error locations and out-of-bounds tests |
| Runtime and interoperability | Strings, managed storage, native calls, standard library foundations and platform ABIs | Cross-language round trips, aliasing and lifetime tests and memory stress measurements |
| Developer tools | Shared frontend, incremental analysis, language server, source debugging, `csxx test`, project references and caching | Consistent editor and CLI diagnostics, cross-file navigation, source breakpoints and reproducible clean builds |
| Distribution | Dependency manifests, lockfiles, versioned SDKs, signed installers and third-party notices | Fresh installs, upgrades, removal and checks of packaged dependencies and licenses |

Open decisions include garbage collection, generic specialization, package indexing and a stable cross-platform ABI. Changes to observable behavior or binary compatibility need examples and acceptance tests before implementation.
