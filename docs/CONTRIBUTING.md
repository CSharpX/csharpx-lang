# Contributing to CSharpX

## Repository language

Use English for all repository content, including documentation, code comments,
diagnostics, examples, templates, commit messages and pull requests. Keep the
[root README](../README.md) as the single getting-started guide. Use Unicode
test data where needed to exercise parsing, encoding and source positions.

## Build and debug

Use stable Rust with Cargo, rustfmt and Clippy on 64-bit macOS or Linux. Install
Clang with support for LLVM IR `ptr` types and a system linker. Set `CSXX_CLANG`
to select a specific compiler. The optional `csxx fmt` command uses
`clang-format` or the executable named by `CSXX_CLANG_FORMAT`.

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
LLVM IR before Clang runs. Both runs should print `Hello, CSharpX!`. Compare
the executables in `examples/Hello/bin/{Debug,Release}` if the result changes
with optimization. For compiler panics, rerun with `RUST_BACKTRACE=1`.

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

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Include the behavior change and test results in your pull request.

## Report a bug

[Open a bug report](https://github.com/CSharpX/csharpx-lang/issues/new?template=bug_report.yml)
with a minimal example, the exact command, expected and actual results, and
redacted `csxx doctor` output. Remove personal details, secrets and private code.
