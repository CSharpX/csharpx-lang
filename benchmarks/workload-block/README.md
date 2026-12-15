# Request logs with reusable byte blocks

[Program.csxx](Program.csxx) is an experimental implementation of the
[request-log workload](../workload/README.md). It reads the same regular
file by path using `File.OpenRead`. The original program receives that file
on standard input. Both emit the same seven tab-separated columns for the
generated workload. Order can differ, so compare complete sorted rows.

## Run the experiment

From a checkout with a compiler that supports `Encoding.UTF8.GetString`,
create a small input and run both strategies.

```sh
printf '/cart\t200\t50\t12\n/cart\t503\t10\t5\n' > requests.tsv
csxx build benchmarks/workload-block/Program.csxx --release
benchmarks/workload-block/bin/Release/Program requests.tsv 3 --copy-route
benchmarks/workload-block/bin/Release/Program requests.tsv 3
```

Both runs print the same row.

```text
/cart	2	0	1	60	17	12
```

The optional size sets a maximum read length in bytes (1 to 1,048,576,
default 16,384). Each read processes only the bytes returned. Complete
records stay in the input array. If a record spans blocks, the reader
retains the incomplete suffix and appends new bytes after it. It grows
the reusable array only if a single record fills it. The scanner searches
for the final LF only in newly read bytes, even with one-byte blocks.

Both strategies consume numeric digits directly. They reject overflow
before narrowing to `int` and accumulate totals in `long`. There are no
temporary strings for the three numeric columns.

- **C · `--copy-route`** decodes a fresh route string for each record and
  looks it up in a `Dictionary<string, Totals>`.
- **D · default** hashes the borrowed bytes, probes a `Dictionary<int, Totals>`
  and compares full byte sequences within each collision chain. On a miss,
  it copies the key bytes and decodes a durable string. A hit reuses the
  previously validated key. The dictionary never keeps the read buffer.

D trades extra storage per unique route and byte comparisons for fewer
allocations on repeated routes. Many distinct routes can erase the
benefit. The simple 32-bit rolling hash has no collision defense beyond
exact byte equality. This experiment assumes a trusted benchmark input.

## Verify and compare

```sh
cargo test --locked --test log_blocks
python3 benchmarks/log_ab.py --compiler target/release/csxx --rows 100000 --rounds 12 --output log-ab.json
```

Build the current compiler first or pass its path. Use `--rows 2048` for a
smoke test or `--rows 1000000` for a larger run. The [comparison](../log_ab.py)
keeps [the original source](../workload/Program.csxx) unchanged. Compare
the same source with the split optimization off and on to measure compiler
effects. C and D are hand-written variants. Their measurements include
opening the file, scanning and formatting the output. The `--empty` option
returns before opening the file and prints nothing.

## Additional input checks

The generator produces LF-terminated ASCII records with nonnegative
integer columns. The block reader also accepts strict UTF-8 route names,
CRLF and a final complete row without a newline. A record must fit within
1 MiB including its LF, which is supplied internally if omitted. Route
names must be nonempty and contain no bytes below 32. The fields after
the route each require one or more ASCII digits in the range 0 through
2,147,483,647. Leading zeros are accepted. Signs, spaces and embedded NUL
in numeric fields are rejected. These explicit rules for malformed input
are specific to the experiment. They make no claim of equivalence to
`int.Parse` on arbitrary text.

Usage and file errors exit with code 1. Malformed input exits with code 2,
reports the one-based line and reason on standard error, and produces no
partial aggregates. Numeric diagnostics identify the field, counting the
route as field 1. The [integration tests](../../tests/log_blocks.rs)
cover both strategies, block boundaries, split UTF-8 and CRLF sequences,
colliding keys, missing fields, oversized records and numeric overflow.
