# Integer arithmetic and checked overflow

Use unsigned integers for bit fields and binary protocols. Use `checked` when
a wrapped result would make a length, offset or counter unsafe.

```csharp
using System;

uint x = uint.MaxValue;
Console.WriteLine(unchecked(x + 1u));
try
{
    Console.WriteLine(checked(x + 1u));
}
catch (OverflowException)
{
    Console.WriteLine("overflow");
}
```

The program prints `0` and `overflow` on separate lines. Replacing `x` inside
`checked` with `uint.MaxValue` makes the sum a constant. The compiler reports
`CSXX2009` before code generation. A handler cannot catch a compile-time error.

## Types, literals and conversions

| Type | System name | Range | Implicit numeric destinations |
| --- | --- | --- | --- |
| [`byte`](byte.md) | `Byte` | 0 to 255 | `int`, `uint`, `long`, `ulong`, `float`, `double` |
| `int` | `Int32` | −2³¹ to 2³¹−1 | `long`, `float`, `double` |
| `uint` | `UInt32` | 0 to 2³²−1 | `long`, `ulong`, `float`, `double` |
| `long` | `Int64` | −2⁶³ to 2⁶³−1 | `float`, `double` |
| `ulong` | `UInt64` | 0 to 2⁶⁴−1 | `float`, `double` |

Use `System.UInt32` or import `System` for `UInt32`. Each type exposes
`MinValue` and `MaxValue`. Converting to floating point can lose precision.

- Decimal, hexadecimal and binary integer literals take the first fitting
  type from `int`, `uint`, `long` and `ulong`. For example, `2147483648` is
  `uint` and `4294967296` is `long`. A directly negated literal can spell
  `-2147483648` or `-9223372036854775808L`.
- `U` selects `uint` or `ulong`. `L` selects `long` or `ulong`. `UL` and `LU`
  select `ulong`. Both cases work. A literal larger than `ulong.MaxValue`
  always fails, including inside `unchecked`.
- In-range `int` constants can also convert to `byte`, `uint` or `ulong`.
  Nonnegative `long` constants can convert to `ulong`. These conversions
  do not permit an implicit narrowing of a variable.
- Byte arithmetic normally promotes to `int`. Combining `uint` and an `int`
  variable gives `long`. With a nonnegative `int` constant, the operation
  can stay in `uint`. Mixing `ulong` with a signed variable needs an explicit
  conversion. Unary minus on `uint` produces `long`. Unary minus on `ulong`
  is invalid.
- A conditional such as `flag ? valueOfTypeUint : 0` has type `uint`.
  Use an explicit type when mixing signed and unsigned values in an array
  initializer or switch expression.

## Overflow and shifts

| Operation | Default | `checked` | `unchecked` |
| --- | --- | --- | --- |
| Constant integral arithmetic and explicit casts | Reject overflow | Reject overflow | Keep low bits |
| Runtime integral addition, subtraction, multiplication, negation, increment and decrement | Wrap | Throw `OverflowException` | Wrap |
| Runtime explicit integral narrowing or change of sign | Keep low bits | Throw if out of range | Keep low bits |
| Runtime integer division or remainder | Throw for zero and signed minimum with −1 | Same | Same |
| Shifts and bitwise operations | Discard shifted-out bits | Same | Same |

Both expression and block forms work. The innermost scope wins. A call
inside `checked` does not change how the called method was compiled.
A lambda observes the context at its definition. A failed checked update
leaves the destination unchanged. Side effects already evaluated in the
receiver, index or argument remain visible.

Shift counts use their low five bits for 32-bit operands and low six bits
for 64-bit operands. `>>` propagates the sign on signed values and fills
with zero on unsigned values. `>>>` always fills with zero. The result
retains the promoted type of the left operand.

For a conversion from `float` or `double` to an integer, truncate toward
zero first. Checked execution rejects NaN, infinity and results outside
the destination range. In unchecked execution, the native backend clamps
to the destination range and maps NaN to zero. A runtime cast to `byte`
first clamps to `int` and keeps the low eight bits. Out-of-range unchecked
floating **constants** convert to zero. Avoid depending on unchecked
out-of-range floating conversions in portable code.

## Library and native code

`Parse` and `TryParse` accept decimal digits, an optional sign and
surrounding ASCII whitespace. Unsigned zero accepts a minus sign.
`TryParse` sets its output to zero on failure. `Parse` distinguishes
`ArgumentNullException`, `FormatException` and `OverflowException`.
Use `ToString()` for default output. Integers support `G`, `D` and `X` in
either case. `D` and `X` allow a minimum digit count from 0 through 99.
For example, `uint.MaxValue.ToString("X8")` yields `FFFFFFFF`.

For integers, `float` and `double`, `N` or `n` groups the whole part in
threes with commas. The optional precision sets 0 through 99 fractional
digits. Bare `N` uses two places and `N0` omits the decimal point.
`ulong.MaxValue.ToString("N0")` yields `18,446,744,073,709,551,615`.
Integer formatting preserves all bits without converting to floating point.
Floating-point formatting rounds the stored binary value to the requested
places, using ties to even. The sign of negative zero is preserved.
`NaN`, `Infinity` and `-Infinity` keep their normal spelling.

The one-string overload uses the default representation for a null or
empty format. Other unsupported strings and out-of-range precisions
throw `FormatException`. [Interpolation](language.md#text-processing)
checks format clauses at compile time. Formatting uses invariant separators
regardless of the user's regional settings.

Unsigned values retain all their bits in arrays, dictionary keys and
supported task results. The compiler uses LLVM `i32` and `i64` with
signedness-specific comparison, division, remainder and extension. Checked
arithmetic uses LLVM overflow intrinsics with a branch to a catchable
fault. The native runtime handles parsing and formatting.

This subset omits `short`, `ushort`, `sbyte`, `decimal`, unsigned enum
bases, culture-specific formats and unsigned JSON contracts. The [scalar C import boundary](language.md#storage-and-native-calls)
accepts `uint` and `ulong` as `uint32_t` and `uint64_t`. Verify that the
C function signature matches. The compiler cannot check the external ABI. See [source compatibility](compatibility.md).

## Try it

[FrameInspector](../examples/FrameInspector/README.md) validates a PNG
header with a [read-only byte view](byte-views.md), computes a 32-bit
CRC and checks a 64-bit allocation estimate before displaying it.

```sh
csxx run examples/FrameInspector --release
csxx test examples/FrameInspector
```

For compiler development, run `cargo test --locked --test integers --test numeric_edges`.
The optional [Roslyn comparison](../tests/compatibility/README.md) also
checks results in both native profiles and diagnostics for invalid constants.
