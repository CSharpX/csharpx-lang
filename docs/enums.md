# Native enums

CSharpX gives each `enum` a distinct value type. The default is `int`. The integral base determines LLVM storage width (`i8` through `i64`), signedness, C ABI and field alignment. Arrays, struct fields, generic methods, collections and task results retain that representation and the enum's identity.

Save the following program as `Permissions.csxx` and run `csxx run Permissions.csxx --release`.

```csharp
using System;

Access mask = Access.Read | Access.Write;
Console.WriteLine(mask);
Console.WriteLine(mask.HasFlag(Access.Read));
Console.WriteLine((long)mask);
mask &= ~Access.Write;
Console.WriteLine(mask switch
{
    Access.Read => "read only",
    Access.None => "no access",
    _ => "other"
});

[Flags]
public enum Access : long
{
    None,
    Read = 1,
    Write = 1L << 1,
    Execute = 1L << 2,
    All = Read | Write | Execute
}
```

The output is

```text
Read, Write
True
3
read only
```

## Declaration and values

- Declare an enum at file or namespace scope. Optional modifiers are `public` or `internal`. A non-generic class can declare a `public`, `internal` or `private` nested enum. Omitted access on a nested enum defaults to private. The supported bases are `sbyte`, `byte`, `short`, `ushort`, `int`, `uint`, `long` and `ulong`. A `using static` directive on the class exposes accessible nested types. A directive on an accessible enum exposes its members.
- The first implicit value is zero. Subsequent implicit values increment the previous member. `default(Access)` and zero-initialized storage always contain zero, even when the declaration has no zero member.
- Initializers accept integral constants, explicit integral casts, arithmetic, shifts, bitwise operators and references to the same enum's members. Members may reference later declarations. Cycles, duplicate names, constant overflow and expressions that need runtime evaluation produce diagnostics. Constant evaluation has a nesting limit of 128.
- Use `Access.Read` or a namespace-qualified spelling at a call site. Members may share a value. An alias compares equal to the original.

## Expressions and conversions

- An integral constant with value zero converts implicitly to an enum. For other integers, use an explicit cast such as `(Access)raw`. Use `(long)mask` or `(int)mask` to extract a number. Converting between different enum types also requires a cast.
- A cast may produce a value without a declared member. By default, constant narrowing must fit the destination and runtime narrowing keeps the low bits. [Checked and unchecked contexts](numerics.md) apply to integral conversions.
- Values of the same enum support equality, ordering, bitwise operations and subtraction. Subtracting two enum values yields their underlying integer type. Adding or subtracting an underlying integer offset yields an enum. Increment, decrement and bitwise complement are available.
- A qualified member works as a constant pattern in `is`, `switch` statements and `switch` expressions. Include a fallback for unnamed values.
- `value.HasFlag(mask)` tests whether every bit in `mask` is set. A zero mask always passes. A mask of another enum type requires an explicit conversion.

## Formatting and limits

`ToString()`, interpolation and console output use the first declared name for an exact match. For an unnamed value with `[Flags]`, the formatter tries larger unsigned masks first and prints the selected names in ascending order, separated by `, `. If any bits remain, it prints the full value in decimal according to the declared signedness. Zero without a declared name prints as `0`. Code shared with other C# implementations should avoid depending on a specific alias name.

The compiler emits a private formatter only for enum types used as text. The `Flags` marker also accepts the `System.Flags`, `FlagsAttribute` and `System.FlagsAttribute` spellings. The compiler recognizes these spellings directly.

This subset excludes nested enums, unsigned or smaller integral bases, arbitrary attributes, reflection, `System.Enum` helpers and format specifiers. See the [shared compiler fixture](../tests/compatibility/match/enums.csxx) and [native regression tests](../tests/enums.rs).
