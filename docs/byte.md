# Unsigned bytes

CSharpX gives `byte` the range 0 through 255. The compiler lowers a value to LLVM `i8` and stores one byte per element in the payload of a native `byte[]`. A buffer has the usual CSharpX array header, length, bounds checks and collector lifetime. Zero and high-bit values are ordinary data. The compiler recognizes `System.Byte` and the short name `Byte` with `using System;`.

## Example

Save this program as `Bytes.csxx` and run `csxx run Bytes.csxx --release`.

```csharp
using System;

byte[] packet = [0, 0x80, byte.MaxValue, 1 + 2];
int sum = 0;
foreach (byte item in packet)
    sum += item;

int next = 0;
packet[next++] = (byte)sum;
Console.WriteLine(sum);
Console.WriteLine(packet[0]);
Console.WriteLine(byte.TryParse("255", out var value));
Console.WriteLine(value.ToString());
```

This prints `386`, `130`, `True` and `255`, each on its own line. The explicit cast keeps the low eight bits of the runtime sum.

## Conversions and operations

- `byte.MinValue` is 0 and `byte.MaxValue` is 255. `default(byte)` and elements of a newly allocated `byte[]` start at zero.
- An `int` constant expression in range converts implicitly to `byte`. A nonconstant `int` or a `long` needs a cast. By default a constant overflow is a compile-time error, even with an explicit cast. Use `unchecked((byte)-1)` for intentional truncation to 255. For example, both `byte b = 256;` and `byte b = (byte)-1;` fail.
- Implicit widening to `int`, `uint`, `long`, `ulong`, `float` and `double` preserves all 256 values. A byte can serve as an array index. Arithmetic, shifts and bitwise operators on two bytes promote to `int`. For example, adding two 255 values produces 510. `++`, `--` and supported compound assignments store a byte again. In a [checked context](numerics.md) overflow throws before the store.
- `Math.Min` and `Math.Max` compare two bytes as unsigned values and return a byte. For a byte and an in-range `int` literal, cast one operand to disambiguate the two overloads. `Math.Abs` widens a byte to `int` because CSharpX lacks the `short` overload.
- `byte.Parse(string)` and `byte.TryParse(string, out byte)` accept decimal digits, an optional leading sign and surrounding ASCII whitespace. `-0` is valid. `Parse` reports invalid text with `FormatException`, out-of-range numbers with `OverflowException` and null input with `ArgumentNullException`. `TryParse` returns false and writes zero on failure.
- Console output, interpolation, concatenation and parameterless `ToString()` render decimal values. Use the binary File APIs or streams to read and write raw bytes.

## Storage and sharing

Struct fields, generic methods, collections, task results and array elements preserve the byte type. Worker tasks can share a byte array. Individual loads and stores of shared elements use one-byte atomics. A compound update such as `buffer[i]++` still performs a separate load and store. Use disjoint ranges or explicit synchronization to coordinate writers. Wait for worker completion before consuming a complete buffer.

The current subset omits `sbyte`, byte-backed enum declarations, spans over other element types, byte parameters in native imports, custom format strings and culture-specific parsing. An explicit integral cast between an existing enum and a byte is supported. Use [read-only and writable byte views](byte-views.md) to inspect or edit a buffer without copying its payload.

## Verification

`cargo test --locked --test bytes` checks the LLVM IR, runs Debug and Release executables with collection stress enabled and verifies diagnostics. The [shared program](../tests/compatibility/match/bytes.csxx) and rejection cases run against Roslyn through `python3 tools/verify_compat.py`. Only that comparison requires a .NET SDK.
