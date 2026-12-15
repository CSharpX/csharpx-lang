# CSharpX 0.5 preview language guide

CSharpX uses a subset of C# 14 syntax. This document describes behavior implemented and tested in the current preview. Valid C# outside this subset can produce a compiler diagnostic. The compiler reads UTF-8 source files and produces native code for the host.

## Programs

An executable has one entry point. Put top-level statements in one source file or define a static `Main` that returns `void` or `int`. A named entry point takes zero parameters or one `string[]`. Top-level statements see an implicit `string[] args`. Both forms exclude the executable name.

```csharp
using System;

class Program
{
    static int Main(string[] args)
    {
        if (args.Length == 0)
        {
            Console.Error.WriteLine("Expected a name.");
            return 2;
        }
        Console.WriteLine("Hello, " + args[0]);
        return 0;
    }
}
```

Classes support static and instance methods with positional parameters. Private methods are accessible only within the class. A `public` or `internal` method is accessible across the source graph. Recursion, forward references and expression-bodied methods are supported. Asynchronous methods are outside the subset.

Declare one initialized local at a time. Use `var` when the initializer determines a concrete type. Blocks, `if`, `else`, `for`, `foreach` over arrays, lists and dictionaries, `while`, `break`, `continue` and `return` follow C# spelling. Operands evaluate left to right. Boolean `&&` and `||` short-circuit. Compound assignment evaluates its target once, before the right operand.

## Values

| Type | Behavior |
| --- | --- |
| `bool` | Boolean values and logical operations |
| `int`, `long` | Signed 32-bit and 64-bit integers |
| `float`, `double` | IEEE binary32 and binary64 arithmetic. Use `1.5f` or `1.5`. |
| `string` | Immutable UTF-8 text. `Length` counts UTF-16 code units. Equality compares contents. |
| `T[]` | One-dimensional, zero-based array with checked indexing. Assignment copies the reference. |
| `class` | A reference to a managed object. Assignment copies the reference. |
| `interface` | A reference to a class instance that implements the declared methods. |
| `struct` | Named public fields. Assignment and argument passing copy the value, including any references it contains. |

Implicit numeric conversions widen in the order `int`, `long`, `float`, `double`. Integer-to-floating-point conversion can lose precision. Constant integer overflow is a diagnostic. Runtime integer addition, subtraction and multiplication wrap. Shifts mask the count to five or six bits. Integer division and remainder perform runtime checks. Floating-point division follows IEEE arithmetic.

Strings, arrays, classes and interfaces can be `null`. Arrays and class instances compare by identity. New array elements and unspecified struct fields start with zero, `false` or `null` as appropriate. Strings support concatenation with strings, numbers and booleans. Concatenating a null string contributes no text. Embedded NUL bytes are preserved in text and rejected in file paths.

```csharp
Point[] points = new Point[2];
points[0] = new Point { X = 3, Y = 4 };
var copy = points[0];
copy.X++;
System.Console.WriteLine(points[0].X);

struct Point
{
    public double X, Y;
}
```

This prints `3`. Other array initializers include `int[] values = { 1, 2 };`, `var values = new[] { 1, 2 };` and `int[] values = [1, 2];`. A `foreach` loop captures its source once and makes the iteration variable read-only.

## Classes and interfaces

```csharp
var counter = new Counter(3);
IIncrement alias = counter;
alias.Add(2);
System.Console.WriteLine(counter.Count);
System.Console.WriteLine(alias == counter);

interface IIncrement
{
    void Add(int amount);
}

class Counter : IIncrement
{
    public int Count { get; private set; }

    public Counter(int start) => Count = start;
    public void Add(int amount) => Count += amount;
}
```

This prints `5` and `True`. Both variables refer to one object. Inside an instance member, `this` denotes the receiver. Local names and parameters take precedence over fields, so `this.count = count;` can copy a parameter into a field with the same name.

- A class can declare multiple instance constructors. It gets an implicit parameterless constructor only if none are declared. Fields and auto-properties start at their zero values. The constructor runs before any object initializer assignments, which run in source order.
- Instance fields and methods default to private. A `readonly` field or a getter-only auto-property can be assigned on `this` in its constructor. A `private set` accessor allows writes from the declaring class. A `get; set;` property allows writes wherever the property is accessible.
- A struct-valued property returns a copy. To change one of its fields, copy the value to a local, update that local and assign it back through a writable property.
- An interface declares public instance method signatures. A class lists the interfaces it implements and supplies a public instance method with matching parameter and return types for each signature. Calls through an interface select the implementation at runtime. The [Objects example](../examples/Objects) shows two implementations in one array.

Interfaces can have type parameters. For example, `class Box<T> : IReader<T>` can implement `interface IReader<T> { T Read(); }`. Each closed interface has its own identity. A class implementing `IReader<int>` cannot implicitly convert to `IReader<long>`. The compiler checks unused generic declarations too.

Interfaces in this preview contain only method signatures. Class and interface inheritance, explicit interface implementations, custom accessors, static fields, declaration initializers and constructor chaining are outside the subset.

## Overloads

Methods and constructors can share a name when their parameter types or parameter counts differ. The return type, visibility, parameter names and `static` modifier do not distinguish signatures. The compiler checks the receiver and the conversions for every argument. It prefers an exact match, then a more specific applicable type. If no candidate wins, `CSXX2008` reports an ambiguous call.

```csharp
Printer.Print(42);
Printer.Print("tea", 2);

static class Printer
{
    public static void Print(int total) => System.Console.WriteLine(total);
    public static void Print(string item, int count) => System.Console.WriteLine(item + " = " + count);
}
```

Overloads work in ordinary classes, generic classes and interfaces. Two declarations that produce the same signature after specialization are rejected. Generic methods cannot share their name with another method. Named arguments, optional arguments and `params` are outside the subset.

## Namespaces and generic types

Use a file-scoped namespace or block declarations. Each block inherits imports from its parent. A directive in one block does not affect its siblings. A file-scoped namespace cannot share a file with top-level statements or block namespaces. Fully qualified names distinguish declarations with the same short name. Ambiguous imports produce `CSXX2016`. The `System` namespace is reserved for built-in APIs. Aliases and static imports are outside this subset.

```csharp
namespace Demo.Collections;

public struct Entry<TKey, TValue>
{
    public TKey Key;
    public TValue Value;
}
```

In another file, import the namespace with `using Demo.Collections;` or use a qualified type such as `Demo.Collections.Entry<string, int>`. Generic structs can nest, occur in arrays and appear in generic method signatures. The compiler generates a distinct native layout for each concrete combination. Fields follow the same value-copy rules as ordinary structs. A recursive reference through an array is valid. Direct recursive embedding and unbounded specialization are errors. Inline value layouts are limited to 64 levels and 4,096 leaf slots.

Generic classes share the same specialization rules. Each instance still has reference identity. For example, `var box = new Box<int>(3); var other = box; other.Value++;` makes `box.Value` equal to `4` with this declaration.

```csharp
class Box<T>
{
    public T Value { get; set; }

    public Box(T value) => Value = value;
}
```

## Generic methods

Call a generic static method with explicit type arguments. Each used combination generates a native specialization. Numeric types, `bool`, `string`, structs, classes and interfaces can serve as type arguments. Methods may use `T[]`. The preview requires explicit type arguments. It does not support array type arguments, constraints, generic instance methods, generic methods inside generic classes or static calls qualified by a constructed type such as `Box<int>.Create()`.

```csharp
int[] values = [42, 7];
System.Console.WriteLine(Items.First<int>(values));

static class Items
{
    public static T First<T>(T[] items) => items[0];
}
```

A generic body must type-check without assuming that `T` supports arithmetic or has particular fields. The compiler checks unused definitions too.

## Collections

Import `System.Collections.Generic` or write a fully qualified type name. The compiler supplies these types without a package reference.

```csharp
using System;
using System.Collections.Generic;

var orders = new List<string> { "tea", "coffee", "tea" };
var counts = new Dictionary<string, int>();
foreach (var order in orders)
{
    counts.TryAdd(order, 0);
    counts[order]++;
}
Console.WriteLine(counts["tea"]);
```

This prints `2`. Run the [Collections example](../examples/Collections) to count command-line arguments and test the library.

| Type | Supported operations |
| --- | --- |
| `List<T>` | Empty or capacity constructor, `Count`, indexer, `Add`, `Insert`, `Remove`, `RemoveAt`, `Contains`, `IndexOf`, `Clear` and `ToArray` |
| `Dictionary<TKey, TValue>` | Empty or capacity constructor, `Count`, indexer, `Add`, `TryAdd`, `Remove`, `ContainsKey` and `Clear` |
| `KeyValuePair<TKey, TValue>` | Default or two-argument constructor and read-only `Key` and `Value` members |

- Lists preserve insertion order. `Remove` deletes the first equal item and returns whether it found one. `IndexOf` returns `-1` on a miss. `ToArray` makes a new array with a shallow copy of each item.
- A dictionary indexer assignment inserts or replaces a value. `TryAdd` returns `false` on a duplicate and keeps the original value. `Add` rejects a duplicate. `Remove` returns `false` on a missing key. Both `new Dictionary<string, int> { { "tea", 2 } }` and `new Dictionary<string, int> { ["tea"] = 2 }` work. The first calls `Add` and the second uses the indexer.
- An indexer evaluates its receiver and key once. A struct-valued item is a copy. To change its fields, update a local copy and write it back.
- `foreach` captures the collection reference once. Lists yield elements. Dictionaries yield `KeyValuePair<TKey, TValue>` values in unspecified order. Modifying a list or adding or removing dictionary entries during iteration causes a runtime error at the next iteration check. Replacing an existing dictionary value is supported.
- Strings compare by contents. Classes and arrays compare by identity. Structs compare field by field, including embedded references. Collection equality treats all floating-point NaNs as equal and both signs of zero as equal. A list can store null references. Dictionary keys must be non-null.
- Negative capacities, invalid list indices, duplicate `Add` calls, null keys and missing-key reads terminate the program with a diagnostic. Use `ContainsKey` or `TryAdd` when a miss or duplicate is expected. Custom comparers, `TryGetValue` with `out` parameters and LINQ are outside this preview.

## Standard library

Use `using System;` and `using System.IO;` for short names or spell out the qualified names.

| API | Behavior |
| --- | --- |
| `Console.ReadLine()` | Read a line, excluding its terminator. Return `null` at end of input. |
| `Console.Write(value)`, `Console.WriteLine(value)` | Write text or a scalar to standard output. `WriteLine()` also works. |
| `Console.Error.Write`, `Console.Error.WriteLine` | Send the same forms to standard error. |
| `File.Exists`, `File.ReadAllText` | Query a file or read UTF-8 text. Reading strips an initial UTF-8 BOM. |
| `File.WriteAllText`, `File.AppendAllText` | Overwrite or append UTF-8 text without adding a newline. |
| `int.Parse`, `long.Parse`, `float.Parse`, `double.Parse` | Parse numeric text using the runtime's locale-independent default. |
| `Math.Sqrt`, `Math.Abs`, `Math.Min`, `Math.Max` | Compute a square root, magnitude or numeric extremum. |

The runtime reports failures such as invalid numeric input, invalid UTF-8, missing files, null dereferences and out-of-bounds access to standard error, then exits with code 1. There are no managed exceptions. Formatting and parsing do not implement .NET culture settings.

## Storage and native calls

Locals have function storage. A single-threaded, nonmoving mark-and-sweep collector manages dynamic strings, arrays and class instances, including cyclic graphs. String literals reside in read-only storage. Allocation requests a collection once the heap crosses its threshold. The runtime handles pending requests at the next loop header that can allocate, including through callees. Local reference slots can keep objects live until the function returns. Straight-line code and recursion without such a loop may grow the heap until a later collection or process exit.

```csharp
int count = 41;
unsafe
{
    int* p = &count;
    *p += 1;
}
System.Console.WriteLine(count);
```

Inside an `unsafe` block, a pointer local can take the address of a mutable `bool`, `int`, `long`, `float` or `double` local or value parameter. Its type must be explicit and match the target. The pointer can read and write the target. Rebinding, arithmetic on addresses, pointer fields, returning pointers and passing them across the C boundary are unsupported.

The [Native example](../examples/Native) binds `[DllImport("__Internal")] public static extern double Scale(double value, int factor);` to a linked C function. Import `System.Runtime.InteropServices` and list the C file in `NativeCompile`. The C implementation must match the declaration. Use `int32_t`, `int64_t`, `float` and `double` for numeric arguments and results, or `void` for a function with no result. The compiler cannot verify the C implementation's ABI. Only build and run trusted native code. This preview does not load dynamic libraries.

## Projects and tests

```xml
<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <AssemblyName>App</AssemblyName>
    <LangVersion>14.0</LangVersion>
  </PropertyGroup>
  <ItemGroup>
    <ProjectReference Include="../MathKit/MathKit.csxxproj" />
    <NativeCompile Include="scale.c" />
  </ItemGroup>
</Project>
```

The property and item groups are optional. A project defaults to an executable named after the manifest. The compiler discovers `.csxx` files recursively, excluding hidden directories, symlinks, `bin`, `obj` and nested project directories. Local item paths are relative to the declaring manifest. The loader does not run MSBuild. [Source packages](packages.md) use an exact version and SHA-256. Only explicit `add` and `restore` operations can fetch remote content.

`csxx new --lib MathKit` creates a source library. Use `csxx add MathKit/MathKit.csxxproj --project App` to insert a reference. The CLI resolves both arguments from the working directory. Referenced projects require `OutputType` set to `Library`. Transitive references are compiled together. Namespaces distinguish their types. Shared dependencies are loaded once. Cycles and duplicate direct references are errors. Libraries can be checked and tested independently.

`csxx test` finds non-generic `public` or `internal` static parameterless `bool` methods named `Test...` in non-generic classes in the selected project. For example, `public static bool TestAdd() => Add(19, 23) == 42;`. A separate `.tests` executable runs them without invoking the application's entry point or discovering tests in dependencies. Each test prints `PASS` or `FAIL`. A false result fails the suite after the remaining tests run. An empty suite or invalid test signature is a diagnostic. A runtime fault terminates the test process.

## Compatibility policy

This is a preview. The source subset, runtime ABI, project schema, diagnostics and SDK layout may change. `LangVersion` identifies the syntax baseline. It does not select a .NET runtime. Rebuild applications and all referenced sources with the same compiler. A stable specification, versioned compatibility guarantees and a supported binary ABI remain [roadmap items](design.md#roadmap).
