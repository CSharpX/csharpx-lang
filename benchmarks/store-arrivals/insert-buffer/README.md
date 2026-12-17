# Experiment M — one INSERT parameter array per StoreApi writer

This local allocation probe runs the [StoreApi writer](../../../examples/StoreApi/Notes.csxx)
against a fresh file-backed SQLite database. It leaves the example, runtime
and fixed-arrival drivers untouched. It opens no HTTP listener.

## Reproduce

Use a local CSharpX compiler, Python 3.11 or newer with SQLite support, Clang
and SQLite development files. From the repository root, choose a fresh
directory under `target` for each run.

```sh
python3 -B benchmarks/store-arrivals/insert-buffer/probe.py --compiler target/release/csxx --count 1024 --output target/insert-1024
python3 -B benchmarks/store-arrivals/insert-buffer/probe.py --compiler target/release/csxx --count 4096 --output target/insert-4096
CSXX_TEST_COMPILER=target/release/csxx python3 -B benchmarks/store-arrivals/insert-buffer/test_probe.py -v
```

The script stages three Release projects in the output directory. Each
project runs once in normal mode and once with `CSXX_GC_STRESS=1`.

- **A** uses the original `Notes.csxx` byte for byte.
- **M** allocates one `string[1]` inside each `ProcessAsync` invocation and
  passes it to both `Change` and `IsolatedChange`. Only INSERT binds the
  slot. A `finally` block clears it on success, ignored rows and exceptions.
- **guard** wraps M's `Change` to inspect the slot on every exit. It runs
  the [fault fixture](../../../tests/native/store_writer.csxx) without
  allocation profiling. The fixture checks savepoint isolation, ignored and
  failed inserts, failed COMMIT, transaction loss, recovery, updates and
  committed text. The optional native test deliberately omits cleanup on
  the injected failure to verify the guard catches retention in both modes.

The [SQLite runtime](../../../runtime/sqlite.c) binds strings with
`SQLITE_STATIC`. Synchronous execution clears bindings before returning a
statement to the cache or finalizes the statement. The array stays local
to one writer. An asynchronous or shared binding path would need its own
lifetime analysis. The guard checks the array slot only.

## Workload and accounting

[Program.csxx](Program.csxx) preloads 16–4096 complete insert commands in
multiples of 16. One worker drains them with the default writer policy,
WAL, FULL or EXTRA synchronization and the existing 16-command cap.
The input rotates through long Unicode text, short text, quotes and a
backslash, a combining character and an embedded NUL. Every value includes
its ordinal. The program checks each reply. After exit, Python reopens the
database read-only and checks WAL mode, integrity, row IDs, exact text and
revisions.

`report.json` includes input and compiler hashes and counters from each
arm's `normal/gc.json` and `stress/gc.json`. The probe requires exactly
two profiled heaps and reports the sole writer's managed allocations.
It checks byte accounting for that heap. The main heap, native channel
storage and SQLite allocations are outside these counters.

## Local observation

On macOS 26.6.2 arm64, the following counts were identical with stress
disabled and enabled. The 1,024-row run reproduced the same figures twice.

| Inserts | A allocations | M allocations | A bytes | M bytes | Bytes saved |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1,024 | 2,062 | 1,039 | 877,865 | 787,841 | 90,024 |
| 4,096 | 8,206 | 4,111 | 3,511,482 | 3,151,122 | 360,360 |

The observed difference was 88 bytes per avoided array, with one array
still allocated per writer. At 4,096 inserts the two arms each collected
four times normally and 4,098 times under stress. Normal writer peak bytes
were 1,053,870 for A and 1,053,762 for M. The smaller allocation total
does not establish lower RSS, faster commits or better Windows tail latency.
An update-only writer would pay for one unused array. Any latency comparison
needs a separate run with profiling disabled on the target volume.

| Input | SHA-256 |
| --- | --- |
| Compiler | `02d2a03f0d9860471fc976c51c519e4a95ec4abef5a92571e7d0769c36f7b9ea` |
| A Notes.csxx | `0f03e438c9979677ef7df788f0affe254c1e120a5137c2bfe6720f7b29b1e3f9` |
| M Notes.csxx | `fc545674d28afb197d0e1a070ef864f95f3fa17b621b35965107c40c8a26aea1` |
