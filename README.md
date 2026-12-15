# CSharpX

**CSharpX — The familiarity of C#, the control of a systems language.**

[![CI](https://github.com/CSharpX/csharpx-lang/actions/workflows/ci.yml/badge.svg)](https://github.com/CSharpX/csharpx-lang/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[Compiler design](docs/design.md) · [Roadmap](docs/design.md#roadmap) · [Contributing](docs/CONTRIBUTING.md)

CSharpX is an experimental native language built around C# syntax. Its compiler, `csxx`, is written in Rust. It parses `.csxx` files, type-checks them and emits LLVM IR directly. Clang optimizes and links a host executable. Neither the compiler nor the resulting program requires .NET, CIL or a JIT.

The prototype supports a small subset of C# 14 for console programs and integer computation. It provides `Console.WriteLine` as a built-in operation. Managed objects, NuGet packages and the full .NET API are outside the current scope.

```csharp
using System;

long total = 0;
for (int n = 1; n <= 100; n++)
{
    total += n;
}
Console.WriteLine(total);
```

Save this as `Sum.csxx`. Running `csxx run Sum.csxx --release` prints `5050`.

## Build from source

Cargo builds the Rust compiler. Once you have `csxx`, you can build CSharpX projects with just `csxx`, Clang and the system linker.

Use a current stable Rust toolchain, a C compiler for Tree-sitter, Clang 15+ and a system linker on 64-bit macOS or Linux. On macOS install Xcode Command Line Tools. On Ubuntu 24.04 install `build-essential clang`. Formatting also uses `clang-format`.

```sh
git clone https://github.com/CSharpX/csharpx-lang.git
cd csharpx-lang
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
csxx doctor
csxx run examples/Hello
csxx run examples/Primes --release
```

The examples print `Hello, CSharpX!` and `78498`. For a persistent local installation, run `cargo install --path . --locked`. Set `CSXX_CLANG` or `CSXX_CLANG_FORMAT` to select a tool by path.

## Start a project

```sh
csxx new Hello
cd Hello
csxx check
csxx fmt --check
csxx emit-ir
csxx build --release
./bin/Release/Hello
```

| Command | Result |
| --- | --- |
| `csxx new <directory>` | Create a `.csxxproj` file and `Program.csxx` without overwriting existing files |
| `csxx check [path]` | Check syntax and types without running Clang |
| `csxx emit-ir [path]` | Print unoptimized LLVM IR |
| `csxx build [path] [--release]` | Generate a native executable and keep the LLVM IR |
| `csxx run [path] [--release]` | Build, run and propagate the program's exit status |
| `csxx fmt [path] [--check]` | Format source files or check formatting without changes |
| `csxx doctor` | Report tool versions and test native compilation and linking |

A path may be a single source file, a project file or a directory containing exactly one project. Omitting it selects the current directory. The [Primes example](examples/Primes) shows how to call a static method from another file.

```xml
<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <LangVersion>14.0</LangVersion>
    <AssemblyName>Hello</AssemblyName>
  </PropertyGroup>
</Project>
```

`csxx` reads this XML itself. The property group and each property are optional. The language version identifies the syntax baseline. Source discovery recursively includes `*.csxx` and skips hidden directories, symlinks, `bin` and `obj`. Unsupported settings are errors. There is no MSBuild evaluation.

| Profile | Native executable | Unoptimized IR | Clang |
| --- | --- | --- | --- |
| Default | `bin/Debug/Hello` | `obj/Debug/Hello.ll` | `-O0` |
| `--release` | `bin/Release/Hello` | `obj/Release/Hello.ll` | `-O2` |

## Language coverage

- Top-level statements or a single parameterless `static void Main()` or `static int Main()`.
- Classes as containers for static methods, positional parameters, recursion and expression-bodied methods.
- Initialized `int`, `long` and `bool` locals, `var` inference and implicit widening from `int` to `long`.
- Arithmetic, bitwise operators, shifts, comparisons, short-circuit logic, assignment and increments.
- Blocks, `if`/`else`, `for`, `while`, `break`, `continue` and `return`.
- `System.Console.WriteLine` accepts no argument, a scalar or a string literal. With `using System;`, the short form works.

Arrays, object instances, general-purpose strings, user-defined value types, namespaces, overloading, generics, exceptions and async are still pending. Out-of-scope constructs can produce a diagnostic even when valid in C#. Runtime division errors terminate the process with a diagnostic. No managed exceptions are generated.

The workspace includes VS Code language associations and check/run tasks for files beside a project manifest. A dedicated language server and source debugger remain on the [roadmap](docs/design.md#roadmap).

## Verification

```sh
cargo test --locked
python3 benchmarks/compare.py
```

The [benchmark](benchmarks/compare.py) checks the answer before comparing whole-process timings for the same prime-counting algorithm in [CSharpX](examples/Primes) and [Rust](benchmarks/primes.rs). This measures one workload, including startup and output. Performance on other workloads remains an open question.

## License

[MIT](LICENSE) © 2026 CSharpX contributors. Dependencies retain their respective licenses.
