# Compatibility contract and beta migration

The 0.40 milestone introduced this proposed 1.x contract. The [0.42 and
RC.4 results](quality-results.md) cover upgrades from the public 0.37
SDK and a direct 0.42 to RC.4 upgrade and rollback on four hosts.
A stable release still depends on the [release gates](roadmap.md#release-decision).
Keep the previous SDK and deployment until rollback has been tested with
your data.

## Compatibility boundary

| Surface | What clients may depend on in 1.x |
| --- | --- |
| Applications | Rebuild supported sources with the next 1.x compiler for the same host, profile and settings. Preserve checked arithmetic, value copies, exception timing, cleanup and published API behavior. See the [language subset](compatibility.md) and the explicit limits below. |
| Input | Preserve documented project inputs, relative references, source packages and format 1 locks. A locked restore must verify archive digests and leave the lock unchanged. Check in the project and lock together. Keep pinned archives available. |
| Commands | Keep the [core option list](../tests/sdk/contract.json) for `new`, `restore`, `check`, `build`, `run`, `test`, `pack` and `publish`. Use exit 0 for success, 1 for a failed check or build, 2 for invalid command syntax. `run` forwards the program status and arguments after `--`. |
| Tool output | Successful `build --json` returns schema 1, profile and absolute executable path. `publish --json` also identifies the output directory. `--print-path` writes the binary path. Read stdout only after checking status. Diagnostics go to stderr. Preserve IDs and source positions for equivalent inputs. Human wording and timings may change. |
| Editor | Keep the schema 1 doctor report and the symbol fields exercised by the [contract](../tests/sdk/contract.json). Accept additive JSON properties. Use UTF-16 positions and versioned LSP diagnostics. An unsaved correction clears a stale error without changing disk contents. |
| Native code | Qualify [C imports and layout probes](native-abi.md) separately on Linux x64, Windows x64 and macOS x64 and arm64. Rebuild the whole application with its dependencies. Retest external C headers and the target's ABI. |

Managed and the documented Hybrid buffers, arenas, borrows and disposal
rules are in scope. Treat runtime object layouts, build caches, generated
IR, the runtime ABI and private storage as compiler-specific. Clear or
isolate caches when diagnosing an upgrade. No .NET assembly, NuGet or
MSBuild compatibility is implied.

Freestanding, Kernel, cross-targets outside the host matrix, generators,
`.csxxlib`, experimental proofs and optimization switches remain previews.
Use [source packages](packages.md) for distribution. The library bundle
contains source and currently requires source rebuilding. Do not distribute
it as a source-free binary.

Add compatible APIs in minor releases. Document corrections with reproductions
and migration examples. Deprecate supported APIs before removal in a later
major version. Re-run the previous release on every proposed patch.

## Upgrading from 0.37

1. Keep the original SDK, VSIX, project files, lock and pinned packages.
   Record their checksums. Back up service data using the database's tools.
   Use separate install and cache directories for each version.
2. Rebuild libraries with their own `DefineConstants`. Schema 2
   `.csxxlib` preserves project boundaries. Rebuild schema 1 bundles with
   mixed settings from the original projects. When packing a library, replace
   manifest-only implicit imports with explicit `using` or `global using`.
   Republish changed sources under a new version and review the lock diff.
3. Replace `snapshot.items[i]` with `snapshot[i]`. Copy to a new array for
   mutation. `new ImmutableArray<int>(input, false)` now takes a snapshot
   even when the caller keeps `input`. The copy is shallow.
4. Put the `await` of an asynchronous value inside the exception handler's
   protected block. A fault before the first suspension in an
   `async ValueTask<T>` body now surfaces on observation. Argument evaluation
   is still synchronous. See [task behavior](tasks.md#valuetask-async-streams-and-worker-transfer).
5. Use constrained generic calls for struct interfaces. Direct boxing into
   an interface local remains unsupported (`CSXX2003`). Access
   `Result<T, TError>` through its tag and public accessors. Its two
   private payloads have no promised size or overlap.
6. End a [borrow](memory.md) before reset, disposal or move (`CSXX2028`).
   Use `using` or `finally` for cleanup on exceptional exits. Do not
   manually dispose a resource twice (`CSXX2035`). A direct native handle
   submitted to a [channel or queue](channels.md#native-ownership) is consumed
   even when the write fails. Wait for capacity before transferring it.
   Retrieve a native handle from a task once. Starting with 0.42, a second
   retrieval throws `ObjectDisposedException` without changing the first handle.
   Direct native worker arguments transfer even on a rejected launch. Replace
   `ValueTask<NativeArena>` and `ValueTask<NativeBuffer<T>>` with `Task` of the
   corresponding type so the result can have one owner.
7. With `build` and `publish`, a relative `--output` directory used to
   produce relative paths in `--json` and `--print-path`. Starting with
   0.42, use the reported absolute paths directly. For example,
   `csxx publish App -o dist --print-path` returns a path you can launch
   after changing directories. With 0.37, pass an absolute directory.
8. Run `csxx doctor --json`, `csxx restore App --locked`, `csxx check App`
   and `csxx test App`. Compare clean, repeated and `--no-cache` builds
   before switching traffic. Validate a write after restarting with the
   previous executable. Retain the previous deployment for recovery.

## Repeating the comparison

In a checkout, use trusted SDK archives, Clang, Node.js, OpenSSL and an
isolated PostgreSQL installation. Set `PGBIN` if the server tools are outside
the search path. Start with a fresh candidate directory containing a single
host ZIP and matching VSIX.

```sh
python3 -B tools/fetch_baseline.py target/baseline
python3 -B tools/verify_upgrade.py target/baseline/csharpx-sdk-*.zip target/candidate/csharpx-sdk-*.zip \
  --previous-editor target/baseline/*.vsix --editor target/candidate/*.vsix \
  --rollback --output target/upgrade.json
```

The check builds a transitive package graph using the previous compiler,
rejects changed pins and checksums, replays unchanged reference sources and
checks a C layout and calls. It pairs each VSIX server with both compilers.
With `--rollback`, StoreApi must recover a committed SQLite update after a
forced stop. OrdersApi must preserve a cancellation and the stock total in
PostgreSQL. Both tests repeat with the previous sources built in each cache
mode, and query the databases independently after recovery. These are
loopback exercises on disposable databases. They do not validate a production
schema change or replace an application-specific backup and restore test.
