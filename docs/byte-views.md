# Spans, `ref struct`, and binary views

Use `System.Span<T>` for writing and `System.ReadOnlySpan<T>` for reading.
Both describe a contiguous range in a managed array, `NativeBuffer<T>`, `NativeArena`, `MemoryMappedFile`, `[InlineArray(N)]` struct, or bounded `stackalloc` buffer. A slice shares
the original storage. A read-only view observes writes through other aliases.

| Element types | Layout |
| --- | --- |
| `byte`, `sbyte`, `bool` | 1 byte per element |
| `char`, `short`, `ushort` | 2 bytes per element |
| `int`, `uint`, `float` | 4 bytes per element |
| `long`, `ulong`, `double`, `IntPtr`, `UIntPtr` | 8 bytes per element (4 bytes for pointer-sized integers on `wasm32`/`thumbv7em`) |
| `decimal` and arbitrary value `struct`s (`where T : struct`) | Target ABI stride of `T` |

Lengths, indices, slice offsets and copy counts use **elements** throughout.
A writable view of four doubles has length 4 and occupies 32 payload bytes.
Conversions preserve the element type. Even equally wide `int` and `uint`
views cannot alias via a cast. Starting in `0.37`, `Span<T>` and `ReadOnlySpan<T>` support arbitrary `struct` and `enum` element types in addition to all built-in scalars, while rejecting reference elements and nested `ref struct` elements.

```csharp
using System;

int[] data = [11, 22, 33, 44];
Span<int> middle = data.AsSpan(1, 2);
middle.Fill(7);
Console.WriteLine(Views.First(data));   // 11
Console.WriteLine(Views.First(middle)); // 7
Console.WriteLine(data[2]);             // 7

static class Views
{
    public static T First<T>(ReadOnlySpan<T> values) => values[0];
}
```

Generic methods can infer `T` from arrays and from compatible span arguments.
Specializations check the concrete element type. A span itself cannot be
passed as an ordinary generic type argument such as `List<Span<int>>`.

[Utf8Fields](../examples/Utf8Fields/README.md) parses stock movements from
a UTF-8 file into a stack buffer of integers. Each call to
`Utf8Parser.TryParse` returns the number of bytes in a numeric prefix.
The example checks the delimiter and advances its input with `Slice`
without allocating a string per field.

## Editing a packet in place

```csharp
using System;

byte[] source = [1, 2, 3, 4];
Span<byte> buffer = stackalloc byte[5];
source.AsSpan().CopyTo(buffer);
ReadOnlySpan<byte> payload = buffer.Slice(0, 4);
payload.CopyTo(buffer.Slice(1));   // Shift right, preserving the original bytes.
buffer[0] = 4;
Console.WriteLine(buffer[4]);      // 4
Console.WriteLine(payload[0]);     // 4
buffer.Slice(1).CopyTo(buffer);    // Shift left.
buffer.Slice(4).Clear();
Console.WriteLine(buffer[0]);      // 1
```

[PacketEditor](../examples/PacketEditor/README.md) adds a header and a
checksum to a sensor message, verifies them and recovers the original
payload in one buffer. Run it with `csxx run examples/PacketEditor --release`.
[ByteViews](../examples/ByteViews) demonstrates aliasing with a byte array.

## Construction and access

| Syntax | Behavior |
| --- | --- |
| `Span<T> s = array;` or `ReadOnlySpan<T> r = array;` | A `T[]` converts implicitly to either view. A null array produces an empty view. |
| `ReadOnlySpan<T> r = s;` | A writable view converts to read-only. The reverse conversion is rejected even with a cast. |
| `array.AsSpan()`, `array.AsSpan(start)`, `array.AsSpan(start, length)` | Writable array views. Bring `System` into scope in the calling file. |
| `new Span<T>(array)`, `new Span<T>(array, start, length)` | Full or checked subrange. Both constructors also work with `ReadOnlySpan<T>`. Only the empty range at zero is valid on a null array. |
| `default`, `new Span<T>()`, `Span<T>.Empty` | Empty views. The read-only equivalents work too. |
| `s.Length`, `s.IsEmpty` | Visible element count and whether the count is zero. |
| `s[i]`, `foreach (var item in s)` | Read an element or iterate in order. Writable indexers support assignment and applicable compound updates. Iteration yields values. |
| `s.Slice(start)`, `s.Slice(start, length)` | Share the backing storage, keeping the receiver's access rights. Offsets are relative to this view. |
| `s.Fill(value)`, `s.Clear()` | Write the given value or the element type's default value to every visible slot. Both require a writable view. |

Use an explicit `T[]` for collection expressions. By-value arguments
and explicit casts support the same conversions as assignment. Exact
overloads win, including a `T[]` overload for an array. If only the
two view overloads match an array, the read-only overload wins.

Range checks first require `0 <= start <= Length` and then
`0 <= length <= Length - start`. Invalid ranges throw
`ArgumentOutOfRangeException` before computing an absolute offset.
An empty slice at the end is valid. Indexing requires `0 <= i < Length`
and throws `IndexOutOfRangeException` before evaluating an assignment's
right-hand side if the index is invalid.

## Reading a little-endian word

```csharp
using System;
using System.Buffers.Binary;

byte[] data = [0, 1, 2, 3, 4, 5, 6, 7, 8];
ulong word = BinaryPrimitives.ReadUInt64LittleEndian(data.AsSpan(1));
Console.WriteLine(word); // 578437695752307201
```

The argument is evaluated once. The method consumes the first eight
visible bytes without advancing the span. Fewer bytes, including a
default span, throw `ArgumentOutOfRangeException`. The compiler can
emit a guarded unaligned LLVM load for private little-endian data.
When workers can share arrays or a native stream can borrow a buffer,
the runtime checks the owner and reads shared bytes individually with
atomic loads. Concurrent updates can produce a mixed word. Synchronize
writers if a consistent snapshot is needed. Disabling inlining uses
the ordinary [library body](../stdlib/BinaryPrimitives.csxx).

For equal-length private spans of 8 through 16 bytes, `SequenceEqual`
compares two words covering the full view. The overlapping head and
tail approach also appears in [.NET SpanHelpers](https://github.com/dotnet/runtime/blob/main/src/libraries/System.Private.CoreLib/src/System/SpanHelpers.Byte.cs).
CSharpX uses its native runtime and requires no .NET installation.

## Searching and parsing byte spans

`Span<byte>` and `ReadOnlySpan<byte>` support `IndexOf(byte)` and
`SequenceEqual(ReadOnlySpan<byte>)`. The index is relative to the view
and is `-1` on a miss. Equality compares the lengths and all visible bytes.
These operations are specific to bytes.

`IndexOfAnyInRange(byte low, byte high)` returns the first relative index
whose unsigned byte distance from `low` is at most the distance from
`low` to `high`. Both distances wrap modulo 256. For example, 254 through
1 includes 254, 255, 0 and 1. Empty spans and misses return -1. To find
the first control byte in a log row use `row.IndexOfAnyInRange((byte)0, (byte)31)`.

On little-endian SSE2 and NEON hosts, private data uses complete 16-byte
vectors followed by a scalar tail. No load extends past the view. Shared
storage uses individual atomic byte reads. As with `SequenceEqual`, a
concurrent writer can change the result during the scan.

With `using System.IO.Hashing;`, call `XxHash32.HashToUInt32(span)` or
`XxHash32.HashToUInt32(span, seed)` with an `int` seed. The result is the
unsigned 32-bit XXH32 digest of the visible bytes, including any zero
bytes. The default seed is zero. This non-cryptographic hash is for
lookup. Compare the full key after a match. For a runnable example see
[ByteSearch](../examples/ByteSearch/README.md).

```csharp
using System;
using System.Buffers.Text;

byte[] row = [52, 50, 44, 55];   // 42,7
ReadOnlySpan<byte> data = row;
int comma = data.IndexOf((byte)44);
if (comma >= 0 && Utf8Parser.TryParse(data, out int first, out int used)
    && used == comma)
{
    int second = int.Parse(data.Slice(comma + 1));
    Console.WriteLine(first + second); // 49
}
```

For `byte`, `int`, `uint`, `long` and `ulong`, `Parse` and `TryParse`
accept a byte view containing an entire decimal integer.
`System.Buffers.Text.Utf8Parser.TryParse` accepts a decimal prefix and
reports the number of bytes consumed. Validate the delimiter before
continuing. No substring or decoded field string is needed.

## Moving elements

Both view types support `CopyTo(Span<T>)` and `TryCopyTo(Span<T>)`.
The destination may be an implicitly converted array. The count is the
source length. The destination tail stays unchanged.

- Overlap in either direction has the effect of copying the original
  source elements through a temporary buffer. Identical ranges work too.
- A short destination stays untouched. `CopyTo` throws `ArgumentException`
  and `TryCopyTo` returns `false`. A successful `TryCopyTo` returns `true`.
- Copying zero elements succeeds without dereferencing either view.
- When the program cannot share arrays, the backend lowers copying to
  LLVM `memmove`. It widens the count to 64 bits before scaling by the
  element width. On worker paths, potentially shared array payloads use
  relaxed atomic reads and writes at the element width, including floating
  point bit patterns. The copy direction accounts for overlapping storage
  even if worker proxies have distinct owners. The operation as a whole is
  **not atomic**. Use disjoint ranges or synchronization for concurrent
  writers. A compound update also consists of separate reads and writes.

## Stack storage and lifetimes

Write `Span<int> work = stackalloc int[256];` or use an explicit
`ReadOnlySpan<int>` local. In an unsafe block an unmanaged pointer is also
supported, for example `nint* outputs = stackalloc nint[3];`. The element
type must match the declaration. Stack-backed pointer locals cannot be
returned or carried across a suspension. Use a synchronous helper when
preparing arrays of output addresses for a native call. An API retaining
the array after return requires separately owned storage.
Only a nonnegative constant length convertible
by the supported constant rules to `int` is accepted. Initialize each
element before reading it. This compiler clears the storage defensively.
Portable C# code should never rely on the initial contents.

The compiler checks the field offsets and padded stride before emitting
LLVM. Pointer and span initializers charge the same budget. Each allocation is
limited to 16,384 bytes, for example 4,096 ints or 2,048 doubles.
Each method has at most 64 allocation sites and
a combined budget of 32,768 bytes across branches. Each site counts at
least one 16-byte slot and rounds up to a multiple of 16. A zero-length
view needs no backing allocation. These limits cover the requested stack
buffers only. Recursion and other frame storage still consume stack.
Reuse storage outside loop bodies. Variable lengths, stack initializers
with elements, pointer forms and `var` declarations report `CSXX2029`.

Views are limited to locals and synchronous by-value parameters. Slices,
read-only conversions and conditional expressions preserve the shortest
available lifetime. A stack view cannot replace an array-backed or
default-initialized local or a caller's parameter. A rejected stack return
or assignment to a wider scope identifies the escape and its allocation.

```csharp
static Span<byte> Invalid()
{
    Span<byte> temporary = stackalloc byte[32];
    return temporary.Slice(1);   // CSXX2028
}
```

### Returning spans, `scoped` parameters, and user-defined `ref struct` types

Starting in `0.37`, CSharpX implements Roslyn's two-level `ref-safe-to-escape` rules and user-defined `ref struct` declarations — with **zero foreign lifetime sigils**:

- **Span-returning methods**: Methods may return `Span<T>`, `ReadOnlySpan<T>`, or a user-defined `ref struct` whenever the returned view derives from caller-owned storage (such as an array parameter, `NativeArena` parameter, or an unscoped `Span<T>` / `ref struct` parameter). Returning a view derived from a local `stackalloc` buffer or a parameter marked `scoped` is rejected at compile time with `CSXX2028`.
- **The `scoped` modifier**: Annotating a parameter (`scoped ReadOnlySpan<byte> scratch` or `scoped PacketCursor cursor`) promises the caller that the view will not escape via the return value or into an outer variable, allowing callers to pass `stackalloc`-backed temporaries safely.
- **User-defined `ref struct` views**: Declare zero-allocation parsers, cursors, and readers such as `public ref struct PacketReader { public ReadOnlySpan<byte> Buffer; public int Offset; }` containing `Span<T>` / `ReadOnlySpan<T>` fields and methods. The compiler forbids placing any `ref struct` in a class field, array, boxed interface, closure capture, generic type argument, or across an `await` suspension (`CSXX2028`).

### Before an await

A named async method or top-level program can finish all view operations
before the first outer statement containing `await`. For example, import
`System` and `System.Threading.Tasks` and call `await ReadAsync(40)` from
the enclosing class.

```csharp
static async Task<int> ReadAsync(int value)
{
    Span<byte> work = stackalloc byte[2];
    work[0] = (byte)value;
    work[1] = 2;
    int sum = work[0] + work[1];
    await Task.Delay(1);
    return sum;
}
```

The compiler moves the statements through the last view use into a
separate synchronous function. Its stack frame exits before suspension.
Only ordinary caller variables can be passed by reference to this helper.
An early return, a `try` region or raw pointers in the extracted statements
prevent this transformation. A view in the suspending statement, after it,
in an async signature or directly in a `Task.Run` body is rejected.
For more complex control flow, put the view in a synchronous helper that
takes an array. A worker may construct its own view in such a helper.
Use [`Memory<byte>`](byte-memory.md) across awaits for bytes. For other
scalars keep the array and create a fresh view in a synchronous helper.

## GC and verification

The private descriptor holds a GC-traced array owner, a 32-bit start,
a 32-bit length and an untraced 64-bit data address. The nonmoving runtime
resolves the address once when constructing an array view. The owner
keeps the entire array alive, even for a small slice. A stack buffer has
no managed owner. Only the compiler can construct this representation.

Run `cargo test --locked --test byte_views --test writable_views --test span31` in
the checkout. Tests compare overlapping subranges against a snapshot,
force collections during argument and index evaluation, inspect
coroutine IR and check allocation counts. The [PNG benchmark](../benchmarks/README.md)
compares two Release compilers on an identical byte-view workload.

The [scalar span model](../formal/ScalarSpan.lean) relates element ranges
to byte offsets and overlapping copies. These results assume a valid
backing allocation and stable contents while copying. The model does not
verify arbitrary concurrent mutation or the native compiler as a whole.
