# Stock movements from UTF-8 bytes

Each signed integer describes a change to warehouse stock. A receipt adds
units and a shipment removes them. The built-in row is `120,-17,5,-8,40`.
Run from a CSharpX 0.31 checkout or an SDK that includes this example.

```sh
csxx run examples/Utf8Fields --release
csxx test examples/Utf8Fields
```

```text
Entries 5
Received 165
Shipped 25
Net 140
```

## Read a file

Save a single row such as `5,-3,2` in `movements.csv`, then pass its path.

```sh
csxx run examples/Utf8Fields --release -- movements.csv
```

This row receives seven units, ships three and increases stock by four.
The input is UTF-8 without a BOM. Use 1 to 16 decimal `int` values separated
by commas, with an optional final LF or CRLF. Spaces, quotes, empty fields,
out-of-range values and extra rows are rejected. The program exits with
status 2 for invalid input or status 1 if it cannot read the file.

## How parsing works

[Program.csxx](Program.csxx) reads a small file into one byte array.
`Stock.Parse` passes each remaining `ReadOnlySpan<byte>` to
`Utf8Parser.TryParse`. A successful parse consumes a numeric prefix. The
caller checks the next byte before advancing the slice, so `12junk` is
rejected even though its first two bytes form a number.

Parsing avoids allocating a string per field. The caller supplies a
64-byte `stackalloc` buffer for 16 integers. On success the parser returns
the number of initialized entries. A failed parse returns zero and the
caller discards partial writes. `Stock.Report` receives only the initialized
slice as `ReadOnlySpan<int>` and accumulates into `long` to handle the full
signed 32-bit range. The file is read in full, so this example is intended
for small local inputs.
