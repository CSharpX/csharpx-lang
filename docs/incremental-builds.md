# Incremental builds and compilation cache

Run these commands from a checkout or an extracted SDK. The installed
compiler still needs Clang and the system linker.

```sh
csxx new Hello
csxx build Hello --release
CSXX_BUILD_TRACE=1 csxx build Hello --release
csxx run Hello --release --no-cache
```

In PowerShell set `$env:CSXX_BUILD_TRACE = '1'` before the second build.
Use `Remove-Item Env:CSXX_BUILD_TRACE` afterwards. Trace records go to
stderr. Each line starts with `csxx-trace ` followed by JSON, so stdout
remains available to programs, `symbols` and `emit-ir`.

## What gets reused

- **Project discovery always runs.** The driver resolves references and
  checks pinned packages. It reads each source once and hashes its exact
  path and contents. File order, whether a source belongs to the current
  project and the application or library role are significant. A restored
  modification time cannot turn a source edit into a hit.
- **An unchanged project** can reuse a successful `check`, serialized
  `symbols` output or the generated LLVM IR, runtime feature set and C
  prototypes. The key accounts for `CSXX_SPLIT_VIEWS` and
  `CSXX_LINQ_FUSION`. Program and test entry points, Debug and Release,
  and builds with and without native inputs have separate product keys.
  `emit-ir` uses the Release IR without a native header. A test build
  cannot certify the application entry point.
- **After an edit**, the compiler reuses unbound trees for unchanged
  files. Projects with eight or more files group these trees into one
  snapshot to reduce filesystem operations. Each entry must still match
  its individual digest. The compiler reruns namespace resolution,
  closure lowering, overload registration and generic expansion.
- **Method bodies** reuse typed HIR through an **order-independent, line-shift-resilient semantic key**. Each method is keyed by its stable semantic identity (qualified owner, name, parameter/return types, and referenced callee signature digests) and line-normalized body syntax rather than raw declaration ordinal or line number. Inserting a new helper method or shifting lines above an unchanged method preserves HIR cache hits for sibling methods and restores exact diagnostic spans on reuse. Incomplete specialization
  rounds are discarded, and validation against generic constraints still runs.
  Reused HIR precedes whole-program optimizations and code generation.
- **Precompiled `.csxxlib` LLVM bitcode, ThinLTO, PGO, sanitizers, and `csxx fuzz`**:
  - Build standalone libraries once into self-contained bitcode + declaration bundles via `csxx build Lib --release --emit-csxxlib` and link them into downstream projects via `<CsxxLibReference Include="../Lib/bin/Release/Lib.csxxlib" />` without reparsing or re-lowering the library's `.csxx` sources.
  - Pass `--lto=thin` or `--lto=full` for cross-module LLVM Link-Time Optimization, and `--pgo-generate[=path]` / `--pgo-use=merged.profdata` for Profile-Guided Optimization.
  - Pass `--sanitize=address|thread|undefined` on `build`, `run`, `test`, or `fuzz` to enable Clang ASan, TSan, or UBSan instrumentation, and run `csxx fuzz` against `[FuzzTarget]` static methods (`ReadOnlySpan<byte>` or `byte[]`) for built-in SanitizerCoverage (`trace-pc-guard` + `trace-cmp`) evolutionary fuzzing and crash reproduction (`--repro`).
- **Native objects** are separate for the LLVM program and embedded C
  runtime. The driver fingerprints the Clang plan, tool location and
  metadata, target, flags and environment. It preprocesses the runtime
  on each build and keys the object on both the original translation unit
  and expanded bytes, including header and macro changes. Independent
  compilations can run in parallel. Explicit `NativeCompile` inputs
  always compile again, including their headers, and force a fresh link.
  Script wrappers and unknown driver plans bypass native object reuse.
- **Skipping the final link** requires a supported macOS or Linux linker
  dependency report, an unchanged driver plan and object bytes, and a
  matching executable already in `bin`. The driver checks recorded
  host inputs and search locations using file identity, size and change
  timestamps. It hashes the installed executable and, for macOS Debug,
  its debug information. Missing outputs or an unreadable dependency
  report force a link. Windows currently relinks even on object hits.
  Deleting `bin` and `obj` alone leaves the compiler cache intact.

The cache format is tied to the compiler sources, standard library,
runtime, Cargo manifest and lockfile, compiler build flags, profile, Rust
toolchain and host target. Different source checkouts can therefore miss
even with the same `csxx --version`. Use a fresh cache or `--no-cache`
after changing a toolchain in place, particularly on filesystems without
reliable change timestamps or when using a custom driver.

## Read the trace

An unchanged build typically reports `frontend`, `object` and `runtime`
hits. A `link` hit means the installed output passed validation. A
`disabled` link can still accompany both object hits. After changing one
method look for `parse` records by file and a `bodies` record with
`reused` and `total`. A `frontend` hit skips those stages entirely.

Durations are elapsed microseconds in `us`. `discovery`, `sources`,
`parse`, `resolve`, `lower`, `generics`, `check`, `optimize` and `ir`
describe frontend work. A frontend miss measures the lookup only.
`pack` and `unpack` cover large syntax snapshots. `generics` and `check`
can occur more than once. `bodies` is part of checking and `resolve` can
include parsing embedded sources. `toolchain` overlaps runtime preprocessing.
`object` covers the generated program, `runtime` includes preprocessing,
`native` covers extra C inputs and `link` includes output verification.
Measure total wall time separately. Adding these intervals double counts
nested and concurrent work.

## Cache location and recovery

| Host | Default directory |
| --- | --- |
| macOS | `~/Library/Caches/csharpx/build` |
| Linux | `$XDG_CACHE_HOME/csharpx/build` or `~/.cache/csharpx/build` |
| Windows | `%LOCALAPPDATA%\csharpx\build` |

`CSXX_CACHE_DIR` selects another directory. Choose a private absolute
path outside source control. Cache contents can include source text, paths
and machine code. Use only trusted local storage. SHA-256 detects accidental
damage and misplaced entries. It does not authenticate a cache supplied by
another user.

Entries are written to temporary files in the same directory and atomically
replaced. An invalid checksum produces a `corrupt` event and a cache miss.
Write errors produce `write_failed` and compilation can proceed. Upgrading
`csxx` automatically sweeps orphaned cache entries from earlier compiler ABIs,
and the shared cache enforces a 512 MiB default cap (`CSXX_CACHE_MAX_MB`
overrides the limit in MiB). To reclaim space on demand, run `csxx clean` to
remove a project's `bin` and `obj` folders, `csxx clean --cache` to clear the
shared build cache from any directory, or `csxx clean --all` to clean both. Do
not delete pinned
source packages. For a one-off clean comparison use `--no-cache` or
`CSXX_NO_CACHE=1`. These bypass reads and writes while retaining normal
project and package validation. `csxx doctor` always exercises native linking.

## Verify an edit

The [BUILD suite](../benchmarks/incremental-build/README.md) compares
incremental and clean compiler status, diagnostics, symbols, emitted
IR, C headers and native behavior after each edit. It also checks
global symbol names and kinds on macOS and Linux. Measurements include
the cost of populating an empty cache. Timing the Rust compiler build
is a separate experiment.

The [editor](https://github.com/CSharpX/csharpx-lang/tree/main/editors/vscode)
tracks UTF-16 edits and document versions in memory, providing Semantic Tokens,
Inlay Hints, Quick-Fix Code Actions, and debounced live unsaved diagnostics by
overlaying dirty buffers into an isolated temporary workspace without mutating
on-disk source files.
