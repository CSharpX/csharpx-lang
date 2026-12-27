# Contributing to CSharpX

## Repository language

Use English for all repository content, including documentation, code comments,
diagnostics, examples, templates, commit messages and pull requests. Keep the
[root README](../README.md) as the single getting-started guide. Use Unicode
test data where needed to exercise parsing, encoding and source positions.

## Build and debug

Use stable Rust with Cargo, rustfmt and Clippy on 64-bit macOS, Linux or Windows. Install
Clang with support for LLVM IR `ptr` types and a system linker. Set `CSXX_CLANG`
to select a specific compiler. The optional `csxx fmt` command uses
`clang-format` or the executable named by `CSXX_CLANG_FORMAT`.

The HTTP and Taskbook tests need libcurl development files on macOS or Linux
(`libcurl4-openssl-dev` on Ubuntu) or WinHTTP in the Windows SDK. HTTP tests
and SDK verification bind temporary ports on `127.0.0.1`. They do not depend
on a public test service.

Run these commands from the repository root.

```sh
cargo build --locked
target/debug/csxx doctor
target/debug/csxx check examples/Hello
target/debug/csxx emit-ir examples/Hello
target/debug/csxx run examples/Hello
target/debug/csxx run examples/Hello --release
```

`check` isolates parsing and type checking. `emit-ir` prints the unoptimized
LLVM IR before Clang runs. Both runs should print `Hello, World!`. Compare
the executables in `examples/Hello/bin/{Debug,Release}` if the result changes
with optimization. For compiler panics, rerun with `RUST_BACKTRACE=1`.

## Debug a CSharpX program

Debug builds emit full local-variable DWARF debug information on macOS and
Linux (keep the macOS `.dSYM` bundle beside the executable) and CodeView `.pdb`
symbols on Windows. Managed exceptions also populate `Exception.StackTrace` and
`Exception.ToString()` with source file and line frames across `async`/`await`
continuations (set `CSXX_STACK_TRACE=1` to print unhandled stack traces to
stderr). From the repository root, run the following commands with LLDB
installed.

```sh
csxx build examples/Measure
lldb examples/Measure/bin/Debug/Measure
```

```text
breakpoint set --file Point.csxx --line 12
run
```

Enter `3` and `4` on separate lines. At the breakpoint, use `bt` to see
`Geometry.Distance` and `Program.Main`, and `frame variable` (or `p`) to
inspect parameters and local variables. Use `continue` to finish.

## Add a language feature

1. Start with a small, valid C# 14 example and an invalid case.
2. In `src/parser.rs`, map the Tree-sitter nodes into `src/ast.rs`. Keep the
   original source location for diagnostics.
3. Check types and scope in `src/sema.rs`. Numeric rules live in
   `src/sema/numbers.rs`. Represent the checked operation in `src/hir.rs`.
4. Emit LLVM IR in `src/llvm.rs`. Test evaluation order and side effects in
   both build modes. Add a regression test for the invalid case and update
   the documented language subset.

## Verify your change

The native task harness can also run separately on Linux and macOS.
It exercises discarded jobs, nested workers, roots, exception ownership
and runtime shutdown. Run the two instrumentation modes separately.

```sh
python3 tools/verify_tasks.py --sanitize address
python3 tools/verify_tasks.py --sanitize thread
```

Run the project checks with the development compiler.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
CSXX_TEST_COMPILER=target/debug/csxx node --test editors/vscode/test/editor.test.js
```

For the [comparison benchmark](../benchmarks/compare.py), run
`python3 benchmarks/compare.py`. It validates both outputs before reporting
whole-process timings for one integer workload.

## Package an SDK release

After the locked build has fetched dependencies, run the following commands.
Use `python` on Windows if necessary.

```sh
python3 tools/package_sdk.py --build
python3 tools/verify_sdk.py
python3 editors/vscode/build_vsix.py
```

The first command builds the release compiler offline with remapped source
paths and packages it with the examples and license notices. The verifier
selects the matching host and compiler version under `target/sdk`. It extracts the archive in a
temporary directory, runs the examples, then creates, tests and links a
fresh library. It also checks deterministic package output, cache restoration and symbols across package boundaries. The VSIX is a separate artifact in the same directory.

Include the behavior change and test results in your pull request.

## Report a bug

[Open a bug report](https://github.com/CSharpX/csharpx-lang/issues/new?template=bug_report.yml)
with a minimal example, the exact command, expected and actual results, and
redacted `csxx doctor` output. Remove personal details, secrets and private code.

## Release gate checks

The CI release gate requires the four native test jobs, the Roslyn
compatibility job and the formal verification job to succeed. A skipped, failed or canceled prerequisite
keeps the gate closed. The workflow uploads staged release artifacts for testing.
It does not publish releases or change repository branch protection.

Use the [release rehearsal](release-rehearsal.md) to repeat the packaged
checks, validate a real publisher signature and compare public downloads.
A passing CI workload covers the selected durations. Promotion also needs
full native runs, the Linux endurance trial and independent onboarding.

- Every host runs `cargo test --locked`, including task transfer, HTTP,
  cancellation, GC and exception regressions in native programs. The
  [cancellation test](../tests/cancellation.rs) exercises normal and stress
  collection in Debug and Release with a process deadline.
- Linux runs the native heap, listener and task harnesses under ASan and UBSan. macOS runs them
  under TSan. These checks complement functional tests. They cover the
  executed paths and cannot prove every scheduling interleaving safe.
- Each host verifies the packaged ZIP with `python3 tools/verify_sdk.py PATH_TO_ZIP`.
  The verifier uses a temporary home and a fresh extraction, selects the
  packaged `csxx` on PATH, creates a consumer outside the SDK and builds the
  bundled JSON, async, HTTP client and API server examples from source. HTTP traffic stays on
  loopback. System compilers, linkers, headers and HTTP libraries must be
  available. The verifier can run without the Rust or .NET SDKs.
- The [differential suite](../tests/compatibility) runs on Linux with its own
  .NET 10 SDK. Run `python3 tools/verify_compat.py` after `cargo build --locked`
  to reproduce it locally.
