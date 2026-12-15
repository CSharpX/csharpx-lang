# Read-only byte views

Use `System.ReadOnlySpan<byte>` to read a region of a `byte[]` in synchronous
code. A slice shares its array with every other view of the same data.

```csharp
using System;

byte[] frame = [0, 0x43, 0x58, 255];
ReadOnlySpan<byte> packet = frame;
var prefix = packet.Slice(1, 2);
Console.WriteLine(prefix[0] + prefix[1]);  // 155
frame[2] = 42;
Console.WriteLine(prefix[1]);             // 42
Console.WriteLine(prefix.Slice(2).IsEmpty); // True
```

Read-only access applies to the view. The underlying array stays mutable,
and a write through any array alias is visible on the next read.
Run the [packet example](../examples/ByteViews) with
`csxx run examples/ByteViews --release`.

## Supported operations

| Expression | Behavior |
| --- | --- |
| `ReadOnlySpan<byte> data = array;` | Implicit conversion from `byte[]`. The same conversion works for assignment and by-value arguments. |
| `(ReadOnlySpan<byte>)array` | Explicit conversion using the same rules. An exact `byte[]` overload wins for an unconverted array. |
| `new ReadOnlySpan<byte>(array)` | View of the whole array. A null array gives an empty view. |
| `new ReadOnlySpan<byte>(array, start, length)` | Checked range relative to the array. Only `(0, 0)` is valid for null. |
| `default(ReadOnlySpan<byte>)`, `new ReadOnlySpan<byte>()`, `ReadOnlySpan<byte>.Empty` | Empty view. A target-typed `default` also works. |
| `data.Length`, `data.IsEmpty` | Number of visible bytes and whether that count is zero. |
| `data[index]`, `foreach (byte value in data)` | Read a byte or iterate over the visible bytes in order. |
| `data.Slice(start)`, `data.Slice(start, length)` | View from `start` to the end or over exactly `length` bytes, relative to the current view. |

The constructor and `Slice` check `0 <= start <= Length` before testing
`0 <= length <= Length - start`. Only then do they add the relative start
to the stored offset. An invalid range throws `ArgumentOutOfRangeException`,
including when adding the requested length to the start would overflow.
Indexing requires `0 <= index < Length` and throws `IndexOutOfRangeException`
otherwise. An empty view at the end is valid and has no readable index.

## Lifetime and compiler restrictions

The native representation is an inline value holding an array reference,
an offset and a byte count. Copying or slicing the value copies this
descriptor and leaves the bytes in place. The GC traces the owner through
the ordinary struct root map. A live slice can retain the **entire** array,
including bytes outside its range. The fields are private to the compiler.

This preview accepts local values and synchronous by-value parameters.
The compiler rejects writes through the view, returns of views, storage in
fields or arrays, generic type arguments, captures by closures or workers,
`ref` and `out` parameters, and native interop using a view. Many of these
checks report `CSXX2028`. Existing assignment, conversion, pointer and
interop diagnostics can also apply.

The lifetime checks are deliberately conservative. An async method,
a `Task.Run` body or top-level code containing `await` cannot use a view, even
temporarily before suspension. Put the whole operation, including the
conversion from an array, in a synchronous helper that takes a `byte[]`
and returns an ordinary value. Keep the array wherever the data needs to
outlive that call.

Only the closed byte type is supported. Writable `Span<byte>`, other
element types, `stackalloc`, and asynchronous `Memory<byte>` leases remain
outside this subset. Create an explicit `byte[]` first when using a
collection expression such as `[1, 2, 3]`.

## Verification

Run `cargo test --locked --test byte_views` in the compiler checkout.
The native tests clear the original variables, force collections during
argument evaluation and read a nested slice in debug and release builds.
They also compare managed allocation counts and bytes for one and 4,096
successful slices of the same input, then write through the array to verify
aliasing. The counters cover managed allocations only.
