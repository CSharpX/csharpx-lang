# Byte views in CSharpX 0.22

Use `System.Span<byte>` for writing and `System.ReadOnlySpan<byte>` for
reading. Both are small values that describe a range in an array or a
bounded stack buffer. Slicing and copying the descriptor leave the bytes
in place. A read-only view observes writes through other aliases.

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
| `Span<byte> s = array;` or `ReadOnlySpan<byte> r = array;` | A `byte[]` converts implicitly to either view. A null array produces an empty view. |
| `ReadOnlySpan<byte> r = s;` | A writable view converts to read-only. The reverse conversion is rejected even with a cast. |
| `array.AsSpan()`, `array.AsSpan(start)`, `array.AsSpan(start, length)` | Writable views of a byte array. Bring `System` into scope in the calling file. |
| `new Span<byte>(array)`, `new Span<byte>(array, start, length)` | Full or checked subrange. Both constructors also work with `ReadOnlySpan<byte>`. Only the empty range at zero is valid on a null array. |
| `default`, `new Span<byte>()`, `Span<byte>.Empty` | Empty views. The read-only equivalents work too. |
| `s.Length`, `s.IsEmpty` | Visible byte count and whether the count is zero. |
| `s[i]`, `foreach (byte b in s)` | Read a byte or iterate in order. Writable indexers support assignment, compound updates and increment or decrement. Iteration yields values. |
| `s.Slice(start)`, `s.Slice(start, length)` | Share the backing storage, keeping the receiver's access rights. Offsets are relative to this view. |
| `s.Fill(value)`, `s.Clear()` | Set every visible byte to a byte value or to zero. Both require a writable view. |

Use an explicit `byte[]` for collection expressions. By-value arguments
and explicit casts support the same conversions as assignment. Exact
overloads win, including a `byte[]` overload for an array. If only the
two view overloads match an array, the read-only overload wins.

Range checks first require `0 <= start <= Length` and then
`0 <= length <= Length - start`. Invalid ranges throw
`ArgumentOutOfRangeException` before computing an absolute offset.
An empty slice at the end is valid. Indexing requires `0 <= i < Length`
and throws `IndexOutOfRangeException` before evaluating an assignment's
right-hand side if the index is invalid.

## Moving bytes

Both view types support `CopyTo(Span<byte>)` and `TryCopyTo(Span<byte>)`.
The destination may be an implicitly converted array. The count is the
source length. The destination tail stays unchanged.

- Overlap in either direction has the effect of copying the original
  source bytes through a temporary buffer. Identical ranges work too.
- A short destination stays untouched. `CopyTo` throws `ArgumentException`
  and `TryCopyTo` returns `false`. A successful `TryCopyTo` returns `true`.
- Copying zero bytes succeeds without dereferencing either view.
- Private storage uses native memory moves and fills. For arrays that
  have been shared with workers, the runtime checks the backing storage
  even when two views have different proxy owners. It chooses the copy
  direction and uses relaxed byte atomics. The operation as a whole is
  **not atomic**. Use disjoint ranges or synchronization for concurrent
  writers. A compound update also consists of separate reads and writes.

## Stack storage and lifetimes

Write `Span<byte> work = stackalloc byte[256];` or use an explicit
`ReadOnlySpan<byte>` local. Only a nonnegative constant length convertible
by the supported constant rules to `int` is accepted. Initialize each
byte before reading it. This compiler clears the storage defensively.
Portable C# code should never rely on the initial contents.

The compiler checks the size before emitting LLVM. Each allocation is
limited to 16,384 bytes. Each method has at most 64 allocation sites and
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

No user method may return a view, even one backed by an array. Pass a
destination into the method or return the array. Fields, arrays of views,
boxing, captures, generic type arguments, `ref` or `out` access to views
or their elements, and [native imports](native-abi.md) of views are
unsupported. Many lifetime checks report `CSXX2028`. Existing conversion,
pointer, syntax or interop diagnostics can also apply.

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
Use [`Memory<byte>`](byte-memory.md) across awaits. Other element types remain open.

## GC and verification

The private descriptor holds a GC-traced array owner, a 32-bit start,
a 32-bit length and an untraced 64-bit data address. The nonmoving runtime
resolves the address once when constructing an array view. The owner
keeps the entire array alive, even for a small slice. A stack buffer has
no managed owner. Only the compiler can construct this representation.

Run `cargo test --locked --test byte_views --test writable_views` in
the checkout. Tests compare overlapping subranges against a snapshot,
force collections during argument and index evaluation, inspect
coroutine IR and check allocation counts. The [PNG benchmark](../benchmarks/README.md)
compares two Release compilers on an identical byte-view workload.
