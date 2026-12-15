# Native text workload

The runtime changes in the 0.11 preview target streaming text programs. The
[request log benchmark](../benchmarks/workload/README.md) reads tab-separated
records, parses numbers, groups requests and writes per-route summaries.
Its Python reference checks every output row.

## Runtime changes

- `Console.ReadLine()` holds the stream lock for one complete call. It reads
  without reacquiring the lock for every byte. A 512-byte stack buffer covers
  short UTF-8 lines. Longer lines spill into a growable buffer. The Windows
  console keeps its UTF-16 conversion path. A lone CR finishes a line
  immediately, including on an open pipe.
- UTF-8 validation skips full words of ASCII with bounded `memcpy` reads.
  Non-ASCII input still goes through scalar validation. `Split` saves up to
  16 delimiter positions while counting fields. Longer records continue the
  search from the last saved boundary. ASCII slices already have a known
  UTF-16 length.
- Integer parsing walks the declared string length once, including optional
  whitespace and sign. An overflow flag survives unsigned wrap. Embedded
  NULs and invalid suffixes still fail, and `TryParse` clears its output on
  failure. Floating-point parsing is unchanged.
- The main thread can reuse swept strings, arrays and instances up to
  128 bytes in size. The free lists match exact allocation sizes and retain
  at most 1 MiB of allocation payloads including object headers. A reused
  block is fully zeroed before initialization. Arrays and instances receive
  fresh identities. Worker heaps, resource handles and GC stress mode bypass
  reuse. GC byte counts describe the managed heap. RSS also includes retained
  blocks, allocator overhead, executable pages and other resident memory.

String keys keep their existing FNV-1a hash over UTF-8 bytes. An equal hash
still requires exact length and content equality. Keeping the hash calculation
read-only preserves immutable literal storage and avoids shared mutable cache
state when a task result changes heaps.

## Reproduce

```sh
cargo test --locked --test runtime_text --test text --test io
python3 tools/verify_tasks.py --sanitize address
python3 tools/verify_tasks.py --sanitize thread
python3 benchmarks/workload.py --rows 100000 --rounds 12 --output results.json
```

The native heap test exercises lifetime, zeroing across object kinds and the
retention cap with reuse enabled. It repeats under `CSXX_GC_STRESS=1`, which
releases dead storage at every collection. Keep stress mode off for timing.

To isolate the runtime effect, compile the same request-log LLVM module from
commit `ff571b9` twice with Clang `-O2`, changing only `runtime/csxx.c`.
A local macOS arm64 comparison with Apple Clang 21.0.0 used 100,000 rows
(3,342,792 bytes), one warmup per binary and 12 alternating whole-process
samples per build. The baseline median was 59.75 ms and the revised runtime
median was 20.11 ms. Median peak RSS measured 2,736 KiB and 2,752 KiB
respectively. These results apply to that host, module and input. Use the
full benchmark above to include changes in the compiler and standard library.

## High-cardinality grouping

[The LINQ benchmark](../benchmarks/linq.py) builds one [integer workload](../benchmarks/linq/Program.csxx)
in Release mode with both compilers. It checks the output of every invocation.
Time includes process startup and shutdown. Use the same Clang, machine and
power settings for both builds. Run with an older executable from revision
`1c59fce` to compare against 0.12.

```sh
cargo build --locked --release
python3 benchmarks/linq.py --baseline /path/to/0.12/csxx --repeats 7
```

The input contains two rows per key. Earlier versions scanned the keys
accumulated so far on each insertion. Hash-based lookup reduces the expected
work to linear time while preserving first-seen order. This workload focuses
on integer keys and does not predict other queries, collision-heavy input or
network throughput.
