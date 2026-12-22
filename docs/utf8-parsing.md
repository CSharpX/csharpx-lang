# Parsing UTF-8 fields in CSharpX 0.32

For an integer field in a byte buffer, pass the relevant
[span](byte-views.md) directly. A slice keeps the underlying storage
alive. The parser reads the bytes without decoding a string, copying the
range or allocating a managed object for the number.

```csharp
using System;
using System.Buffers.Text;

byte[] input = [45, 52, 50, 44, 55];
ReadOnlySpan<byte> row = input;
if (Utf8Parser.TryParse(row, out int delta, out int n)
    && n < row.Length && row[n] == 44)
{
    int last = int.Parse(row.Slice(n + 1));
    Console.WriteLine(delta + last); // -35
}
```

The [stock movements example](../examples/Utf8Fields/README.md) handles
missing values, extra separators, overflow, CRLF and capacity limits.
It uses a stack buffer for the decoded numbers. Reading a file into
a byte array still allocates the array. For a large file, see the
[reusable block reader](../benchmarks/workload-span/Program.csxx).

The 0.32 private-buffer fast path can inspect eight available bytes
at once. If a delimiter occurs in that word, it converts only the digit
prefix. Longer fields still have to pass the overflow check. A short
buffer or shared array can always take the scalar path. See the
[packed prefix model](../formal/README.md) for the scope of the proof.

## Choose a grammar

All three calls below accept a byte array, a writable byte span or a
read-only byte span. Targets are `byte`, `int`, `uint`, `long` and `ulong`.
The input is a sequence of bytes. Only ASCII decimal digits are accepted.

| Operation | Accepted field | Failure |
| --- | --- | --- |
| `int.Parse(bytes)` | Entire field, optional ASCII whitespace and sign | `FormatException` for syntax, `OverflowException` for range |
| `int.TryParse(bytes, out int n)` | Same as `Parse` | Returns false and writes zero |
| `Utf8Parser.TryParse(bytes, out int n, out int used)` | Decimal prefix, optional sign for signed targets only, no leading space | Returns false and writes zero to both outputs |

A complete unsigned field can have a plus sign or represent negative zero.
A prefix for an unsigned target rejects both signs. Empty and sign-only
inputs fail. A prefix ends on the first non-digit, even a NUL or a byte
outside ASCII. Check `used` and the delimiter, or use the complete-field
operation to reject trailing data. No format argument, number style,
culture, floating-point or date parser is available for byte spans.

`view.IndexOf((byte)44)` returns the first matching **byte offset** or
`-1`. `view.SequenceEqual(other)` checks both length and bytes. Two empty
views match. These two operations are specific to byte spans. A worker
can read a shared byte array through a local view. Reads of shared storage
use individual atomic bytes. Hold a lock or transfer ownership when a
consistent record matters. No operation here promises a snapshot across
a concurrent write.

## String operations

`s.IndexOf(string)`, `s.StartsWith(string)` and `s.EndsWith(string)` compare
ordinally, including embedded NUL. There is no locale-sensitive comparison
or normalization. This can differ from the culture-sensitive overloads
in .NET. An empty pattern matches at zero and at either end. A missing
substring returns `-1`. String offsets count **UTF-16 code units**.
For example, `"A🚀B".IndexOf("B")` returns 3.

An integral `Parse(s.Substring(start, length))` or
`Parse(s.Substring(start))` consumes the checked range directly. Invalid
boundaries, including a cut through a surrogate pair, still throw
`ArgumentOutOfRangeException`. A separately stored substring is an
ordinary string. The [split optimization](log-performance.md) can also
avoid materializing numeric fields. Text values that escape are copied.

## Implementation and checks

Private input with at least eight remaining bytes can use the
[adapted Rust digit operations](../runtime/third_party/rust/README.md).
The load uses `memcpy` to support unaligned data. Short and shared inputs
have scalar paths. In unshared release builds, `TryParse` and
`Utf8Parser.TryParse` over byte spans also emit an inline fast path for
one to nine positive ASCII digits (with an extra range check for `byte`)
before falling back to the runtime helper for signs, whitespace, empty
inputs or ten-or-more digits.

[Lean models](../formal/README.md) cover packed conversion, decimal
limits, span offsets and [loop guards](bounds-checks.md). The native
oracle compares private and shared paths with the model, including
unaligned slices and malformed inputs. The [integration tests](../tests/utf831.rs)
also compare managed allocation counts for one and ten thousand iterations.
Those checks do not establish correctness for the entire compiler or
for unsynchronized writes.
