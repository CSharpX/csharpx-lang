# CSharpX

**CSharpX — The familiarity of C#, the control of a systems language.**

[![CI](https://github.com/CSharpX/csharpx-lang/actions/workflows/ci.yml/badge.svg)](https://github.com/CSharpX/csharpx-lang/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Language guide](docs/language.md) · [Compiler design](docs/design.md) · [Roadmap](docs/design.md#roadmap) · [VS Code and LSP](editors/vscode) · [Contributing](docs/CONTRIBUTING.md)

CSharpX is an experimental systems language with C# syntax. The Rust compiler, `csxx`, type-checks `.csxx` files and emits LLVM IR directly. Clang compiles and links a native executable with a small C runtime. The entire pipeline runs without .NET, CIL or a JIT.

The 0.2 preview implements a subset of C# 14. You can build command-line tools, define value types, specialize static generic methods and call C functions. The preview uses process-lifetime storage for arrays and dynamic strings. Long-running applications and full .NET compatibility are outside its current scope.

```csharp
using System;

double[] samples = [3, 4];
double sum = 0;
foreach (double x in samples)
{
    sum += x * x;
}
Console.WriteLine("Distance: " + Math.Sqrt(sum));
```

Save this as `Distance.csxx` and run `csxx run Distance.csxx`. It prints `Distance: 5`.

## Get the preview SDK

Download a platform artifact from a successful [CI run](https://github.com/CSharpX/csharpx-lang/actions/workflows/ci.yml). Extract the artifact and the SDK ZIP inside it. Add the SDK's `bin` directory to your `PATH` or use `./bin/csxx` directly. Each archive contains a host compiler, examples and license notices. The Linux artifact also includes the platform-independent VS Code extension.

**Cargo is only needed to build the compiler from source.** Compiling CSharpX projects requires Clang 15+ with the system headers and linker. Formatting also needs `clang-format`.

| Host | Tools |
| --- | --- |
| macOS | Xcode Command Line Tools |
| Linux | Clang and a C development environment, e.g. `clang build-essential` on Ubuntu |
| Windows x64 | LLVM on `PATH` and the Visual Studio C++ Build Tools with the Windows SDK. Use a developer shell. |

Set `CSXX_CLANG` or `CSXX_CLANG_FORMAT` to choose a tool by path. Run `csxx doctor` to check the installation.

## Try the examples

Run these commands in the extracted SDK or the repository root with `csxx` on `PATH`.

```sh
csxx run examples/Hello
csxx run examples/Measure -- report.txt
csxx test examples/Measure/Geometry
csxx run examples/Memory
csxx run examples/Native
csxx run examples/Primes --release
```

- [Measure](examples/Measure) reads two coordinates. Enter `3` and `4` on separate lines to see `Distance from origin: 5`. It writes the result to a new UTF-8 file if a path is supplied. The [Geometry library](examples/Measure/Geometry) includes two tests.
- [Memory](examples/Memory) swaps two array elements with `Swap<int>` and updates a local through a pointer. It prints `42`.
- [Native](examples/Native) calls a C function linked into the executable. It prints `6`.
- [Primes](examples/Primes) counts primes up to one million. It prints `78498`.

## Create a project

```sh
csxx new App
csxx new --lib MathKit
csxx add MathKit/MathKit.csxxproj --project App
csxx test MathKit
csxx check App
csxx run App
csxx build App --release
```

Open `App/Program.csxx` and replace its contents with `System.Console.WriteLine(MathKitLibrary.Add(19, 23));`. Run `csxx run App` again to print `42`. See the [project format and test conventions](docs/language.md#projects-and-tests) for details.

| Command | Result |
| --- | --- |
| `csxx new [--lib] <directory>` | Create a console application or source library |
| `csxx add <library.csxxproj> [--project path]` | Add a local project reference |
| `csxx check [path]` | Check syntax and types without Clang |
| `csxx emit-ir [path]` | Print LLVM IR without debug metadata |
| `csxx build [path] [--release]` | Build a native executable, retaining the IR |
| `csxx run [path] [--release] [-- args...]` | Compile, run and propagate the exit status |
| `csxx test [path] [--release]` | Build and execute the project's native tests |
| `csxx fmt [path] [--check]` | Format the project's own sources or check formatting |
| `csxx doctor` | Check tool versions, native compilation and linking |

A path can be a single `.csxx` file, a `.csxxproj` file or a directory with one project. Omitting the path selects the current directory. The default build writes `bin/Debug/App` and `obj/Debug/App.ll`. Optimized builds use `Release` and `-O2`. Windows executables end in `.exe`.

## Build from source

Install current stable Rust with Cargo and the host tools listed above.

```sh
git clone https://github.com/CSharpX/csharpx-lang.git
cd csharpx-lang
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
csxx doctor
csxx run examples/Hello
```

In PowerShell, use `$env:PATH = "$PWD\target\release;$env:PATH"` for the PATH step. For a persistent local installation, run `cargo install --path . --locked`.

See [Contributing](docs/CONTRIBUTING.md) for tests, [source debugging](docs/CONTRIBUTING.md#debug-a-csharpx-program), benchmarks and packaging. The [editor guide](editors/vscode/README.md) covers VSIX installation, project diagnostics, completion and the standalone language server.

## License

[MIT](LICENSE) © 2026 CSharpX contributors. Dependencies retain their respective licenses.
