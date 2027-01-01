# CSharpX language guide

CSharpX uses an expanded subset of C# 14/15 syntax. Valid C# outside this subset can produce a compiler diagnostic. The compiler reads UTF-8 source files and produces native code for the host or any of 14 cross-compilation targets.

This guide tracks the development compiler. See the [0.37 public guide](https://github.com/CSharpX/csharpx-lang/blob/v0.37.0-beta.1/docs/language.md)
for the downloadable SDK, the [migration notes](stability.md#upgrading-from-037)
for changes through 0.42 and the [compatibility matrix](compatibility.md)
for supported semantics, library differences and Roslyn checks.

See [method contracts](proofs.md)
for `Requires`, `Ensures`, `Invariant` and `Decreases` across scalars, value `struct`s, `Span<T>`, and `--bare-metal`. Verification is
opt-in. These attributes do not add checks to a running program.

## Programs

An executable has one entry point. Put top-level statements in one source file or define a static `Main` that returns `void` or `int`. An `async` entry point returns `Task` or `Task<int>`. A named entry point takes zero parameters or one `string[]`. Top-level statements see an implicit `string[] args`. Both forms exclude the executable name.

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

Classes and structs support static and instance methods (including user-defined `struct` constructors, `readonly struct`, and computed properties) with positional parameters. Private methods are accessible only within the declaring type. A `public` or `internal` method is accessible across the source graph. Recursion, forward references and expression-bodied methods are supported. Static `async` methods and instance `async` methods on immutable receivers or structs can start [native tasks](tasks.md). Built-in value types include `bool`, `char`, `sbyte`, `byte`, `short`, `ushort`, `int`, `uint`, `long`, `ulong`, `float`, `double`, 128-bit `decimal`, `IntPtr`/`UIntPtr`, and nullable value types `T?` (`Nullable<T>`).

Declare one local at a time. Use `var` when the initializer determines a concrete type. An explicitly typed local can start without an initializer, as in `int count;`. Assign it on every reachable path before reading it. The checker tracks whole locals, so assign an entire struct before using its fields.

Blocks, `if`, `else`, `for`, `foreach` over arrays, lists and dictionaries, `while`, `do ... while`, `break`, `continue` and `return` follow C# spelling. Operands evaluate left to right. Boolean `&&` and `||` short-circuit. Compound assignment evaluates its target once, before the right operand.

## Branches and patterns

The conditional operator `test ? yes : no` evaluates one branch. `is` tests
literal constants including `null`, numeric comparisons and
[property patterns](#property-patterns). Combine these tests with
`not`, `and` and `or`. A switch evaluates its input once. Labels and
optional `when` clauses are tested in source order.

```csharp
using System;
int value = 42;
string group = value switch
{
    < 0 => "negative",
    0 or 1 => "small",
    >= 2 and < 100 when value % 2 == 0 => "even",
    _ => "other"
};
Console.WriteLine($"{group} {value}");
```

Switch expressions over open domains (such as `int` or `string`) require a final `_` arm. Over closed domains — `bool`, `enum`, nullable `T?`, `Option<T>`, and `Result<T, TError>` — the compiler verifies full variant coverage (such as `{ IsSome: true }` and `{ IsSome: false }`, or `{ IsOk: true }` and `{ IsOk: false }`) without requiring a redundant `_` discard, and reports `CSXX2036` when any case is uncovered. Statement sections can share
ordinary case labels and end in `break`, `continue`, `return` or `throw`. The compiler
accepts up to 64 arms or labels, up to 64 terms per pattern group and a separate default section. It rejects fallthrough, `goto case`,
nonterminal breaks targeting the switch and list patterns. The compiler
checks duplicate literals and repeated pattern tokens, ignoring comments,
spacing and binding names. It recognizes unreachable arms after
a catch-all for null, non-null values or both. A guarded arm never proves
coverage.

### Stack sum types (`Option<T>` and `Result<T, TError>`)

`System.Option<T>` and `System.Result<T, TError>` are zero-allocation `readonly struct` sum types available in all four memory profiles (`Managed`, `Hybrid`, `Freestanding --no-gc`, and `Kernel --bare-metal`). Construct values with `Option.Some(value)`, `Option.None<T>()` (or `Option<T>.None`), `Result<T, TError>.Ok(value)`, and `Result<T, TError>.Err(error)` (or `Fail(error)`), and match them exhaustively with standard C# property patterns:

```csharp
using System;

Result<int, int> ParsePort(int raw) =>
    raw > 0 && raw <= 65535
        ? Result<int, int>.Ok(raw)
        : Result<int, int>.Err(-1);

string label = ParsePort(8080) switch
{
    { IsOk: true, Value: var port } => $"port:{port}",
    { IsOk: false, Error: var code } => $"err:{code}"
};
Console.WriteLine(label);
```

Omitting either branch above produces compile-time diagnostic `CSXX2036` (with an automatic VS Code / LSP quick-fix to insert the missing arms). Both types also provide `TryGetValue(out T value)` (`TryGetError(out TError error)` on `Result`) and `UnwrapOr(defaultValue)`.

### Property patterns

Use a property pattern in `is`, a switch expression or a `case` label to
test accessible instance fields and readable properties on records,
classes and structs. Nested and dotted names have the same meaning.

```csharp
using System;
var invoice = new Invoice(new Customer(7), new[] { 5, 10 });
Console.WriteLine(invoice is { Buyer: { Id: > 0 }, Lines.Length: >= 2 });
string priority = invoice switch
{
    { Buyer.Id: > 0, Lines.Length: >= 2 } => "bulk",
    { Buyer: null } => "guest",
    _ => "standard"
};
Console.WriteLine(priority);

record Customer(int Id);
record Invoice(Customer? Buyer, int[] Lines);
```

This prints `True` and `bulk`. A missing buyer fails the first arm and
selects `guest`. A null invoice fails both arms and selects `standard`.
The empty pattern `{ }` matches any non-null input. Every intermediate
receiver in a dotted path must be non-null, even for a test like
`{ Buyer.Name: null }`. The final member may be null. Use `{ Buyer: _ }`
to require an accessible member without reading its value.

CSharpX evaluates the input once and reads a member path on first use.
It reuses the value across alternatives and switch arms within that
evaluation. If a `when` guard changes an object and returns false, the next
arm sees cached values on paths already tested and current values on paths
it first reads. Each loop iteration starts a fresh match. Keep getters
free of side effects because other C# compilers may order tests differently.

Each clause accepts up to 64 members. One `is` or switch accepts up to
64 distinct paths, counting prefixes such as `Buyer` in `Buyer.Id`.

### Pattern variables and positional records

The 0.30 development compiler supports variable declarations in `is`,
switch expressions and switch statements. Match an order by position,
capture its quantity and require a non-null customer name.

```csharp
using System;
var order = new Order(7, new Buyer("Ada"), 3);
if (order is Order(var id, { Name: string buyer }, > 0 and var count)
    && count < 10)
{
    Console.WriteLine($"{id} {buyer} {count}");
}
var action = order switch
{
    { Buyer.Name: var name } when name == "Ada" => "priority",
    { Buyer.Name: string name } => name,
    _ => "review"
};
Console.WriteLine(action);

record Buyer(string? Name);
record Order(int Id, Buyer? Buyer, int Count);
```

This prints `7 Ada 3` and `priority`. A `var` pattern accepts null, so
`{ Buyer.Name: var name }` succeeds when the buyer exists but its name
is null. The `string name` pattern requires a non-null string. A designation
after a recursive pattern, such as `{ Count: > 0 } item`, binds the entire
matched value. A binding on a struct copies its value.

The compiler assigns variables only after the whole pattern succeeds.
In `if (x is not { Name: string n }) return;` the following statements
can use `n`. A failed match alone leaves it unassigned. A switch guard and
its arm share a scope. A different arm can reuse the same name. Each
iteration creates a fresh captured binding. The usual restrictions on
[worker captures](tasks.md) apply. Bindings under `or` or a nested `not`
are rejected.

A stated pattern type must equal the static input type. Runtime downcasts,
boxing and tests of nullable type annotations are unsupported. Positional
patterns use the generated `Deconstruct` order of record classes and
record structs, including closed generic records. Supply one pattern per
positional property. Labels are optional at each position and must match
the corresponding parameter name exactly. For `record Point(int X, int Y)`,
`Point(X: var x, Y: 0)` and `Point(var x, Y: 0)` are equivalent.
`Point(Y: 0, X: var x)` is an error because labels cannot reorder positions.
Extra fields and computed getters do not add positions. Tuple values support
positional patterns. Custom deconstructors in positional patterns are unsupported.
Use a final unguarded `_` in a switch expression.
The limits are 64 positions per clause and 64 bindings per pattern.
Each positional slot counts toward the 64 distinct paths per match.

## Nulls and construction

Reference annotations such as `string?`, `Box?` and `int[,]?` preserve
the underlying reference type. They do not activate flow warnings.
Nullable values such as `int?` are unsupported.

```csharp
string?[]? words = null;
int index = 0;
string first = words?[index++] ?? "missing";
words ??= new string?[1];
words[0] ??= first;
System.Console.WriteLine($"{index} {words[0]}");
```

This prints `0 missing`. Conditional member and element access skip
arguments and indexes for a null receiver. A conditional assignment such
as `box?.Value = Next()` must be a statement. A value-type result of
conditional access needs an immediate fallback, as in `name?.Length ?? 0`.
An unparenthesized chain such as `root?.Child.Name` skips both accesses when `root` is null. Use `root?.Child?.Name` to guard `Child` too. Parentheses end the chain. `??` and `??=` evaluate the
right operand only for null. `??=` also skips the store for a non-null value.

`default(T)` produces a zeroed value or null. The bare `default` literal
works in explicitly typed locals, assignments and returns. Use explicit
types when resolving overloaded calls. An explicitly typed class, struct
or collection local can supply the type to `new`, for example
`List<string> names = new() { "Ada" };`.

## Values

| Type | Behavior |
| --- | --- |
| `bool` | Boolean values and logical operations |
| [`byte`](byte.md) | Unsigned integer from 0 to 255, one byte per array element |
| `int`, `long` | Signed 32-bit and 64-bit integers |
| [`uint`, `ulong`](numerics.md) | Unsigned 32-bit and 64-bit integers |
| [`Memory<byte>` and `ReadOnlyMemory<byte>`](byte-memory.md) | Managed ranges with `AsMemory`, `Slice`, `Span`, `ToArray` and checked copies. Use `System.Buffers` to rent arrays or disposable owners. [Asynchronous stream transfers](stream-memory.md) can use a range across awaits. |
| [`Span<T>` and `ReadOnlySpan<T>`](byte-views.md) | Synchronous views of scalar elements in a tracked array or a bounded `stackalloc T[N]` buffer. Both support `Slice`, `CopyTo` and `TryCopyTo`. A writable view adds index assignment, `Fill` and `Clear`. |
| `float`, `double` | IEEE binary32 and binary64 arithmetic. Use `1.5f` or `1.5`. |
| `string` | Immutable UTF-8 text. `Length` counts UTF-16 code units. Equality compares contents. |
| `T[]` | One-dimensional, zero-based array with checked indexing. Assignment copies the reference. |
| `T[][]` | Jagged array. `new T[n][]` allocates n null row references. Rows can have different lengths. `int[][] a = [[1], [], [2, 3]];` supplies a type for every collection. |
| `T[,]`, `T[,,]`, … | Rectangular, zero-based arrays of rank 2 through 32 with checked coordinates. |
| `class` | A reference to a managed object. Assignment copies the reference. |
| `interface` | A reference to a class instance that implements the declared methods. |
| `struct` | Named public fields. Assignment and argument passing copy the value, including any references it contains. |
| [`record struct`](#positional-record-structs) | Positional properties, value copies, equality, hashing and deconstruction. Add `readonly` for init-only properties. |

[Numeric promotions](numerics.md) depend on signedness, width and constant values. Integer-to-floating-point conversion can lose precision. Integer constants are checked by default. Runtime integer addition, subtraction and multiplication wrap by default. Use `checked` or `unchecked` around an expression or block to override that behavior within its lexical scope. Shifts mask the count to five or six bits. Integer division and remainder perform runtime checks. Floating-point division follows IEEE arithmetic.

Use `int[,] grid = {{1, 2}, {3, 4}};` or `new int[rows, columns]` for
two-dimensional storage. Initializer rows must have equal lengths. Access
a cell with `grid[row, column]`. A `foreach` visits cells in row-major
order. `Rank`, `Length` and `GetLength(axis)` return the number of axes,
total element count and size along a zero-based axis. These members also
work on `T[]`. Empty dimensions retain their sizes. Negative lengths,
an element count above `int.MaxValue` and invalid coordinates fail before
access. The compiler also accepts `int[,,] volume = {{{1, 2}}, {{3, 4}}};`
and `new float[batch, channels, height, width]`. Each level of a nested
rectangular initializer must have a consistent extent. Specify the
element type explicitly. A jagged array such as `int[][]` is a different
type. Mixed jagged and rectangular rank specifiers remain unsupported.

Strings, arrays, classes and interfaces can be `null`. Arrays and ordinary class instances compare by identity. [Positional records](#positional-record-classes) compare by value. New array elements and unspecified struct fields start with zero, `false` or `null` as appropriate. Strings support concatenation with strings, numbers and booleans. Concatenating a null string contributes no text. Embedded NUL bytes are preserved in text and rejected in file paths.

```csharp
Point[] points = new Point[2];
points[0] = new Point { X = 3, Y = 4 };
var copy = points[0] with { X = 5 };
System.Console.WriteLine(points[0].X);
System.Console.WriteLine(copy.X);

struct Point
{
    public double X, Y;
}
```

This prints `3` and `5`. A `with` expression on a user-defined struct takes a snapshot before running the first initializer. Each update runs once in source order, even if a later initializer reads the original storage. Nested values copy by value. Reference fields still point to the same objects unless replaced. Updating an ordinary struct this way uses LLVM aggregate operations and requires no separate heap allocation for the copy. Library types such as `KeyValuePair`, `Memory<byte>` and `Span<byte>` do not expose their storage to this syntax.

Other array initializers include `int[] values = { 1, 2 };`, `var values = new[] { 1, 2 };` and `int[] values = [1, 2];`. A `foreach` loop captures its source once and makes the iteration variable read-only.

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
- A `get; init;` auto-property accepts writes in an object initializer and on the current receiver in a constructor. It cannot be reassigned afterwards or passed by reference. The preview requires the same accessibility for the getter and the init accessor.
- Use `required` on a public writable field or a public auto-property with a public `init` or `set`. Every object initializer must supply each required member, including inherited ones. A write in the constructor does not waive that requirement. This is a check for a supplied value. It does not guarantee a non-null value. A type with required members cannot satisfy a generic `new()` constraint. The preview does not recognize `SetsRequiredMembers`.
- A struct-valued property returns a copy. To change one of its fields, copy the value to a local, update that local and assign it back through a writable property.
- An interface declares public instance method signatures. A class lists the interfaces it implements and supplies a public instance method with matching parameter and return types for each signature. Calls through an interface select the implementation at runtime. The [Objects example](../examples/Objects) shows two implementations in one array.

Interfaces can have type parameters, and **`struct`, `readonly struct`, and `record struct` types can implement interfaces without heap boxing**:

- **Zero-cost generic monomorphization (`where T : struct, IInterface`)**: Constrained generic methods specialize per concrete value type and lower interface calls (including C# 11 `static abstract` and `static virtual` interface methods) to direct static LLVM `call` instructions with zero allocation or vtable indirection.
- Pass a struct to a constrained generic parameter by value to copy it. Direct assignment of a struct to an interface variable is rejected (`CSXX2003`). The compiler does not create a boxed copy or let a reference to a temporary struct escape. Class instances can still be passed through interface references.
- `Result<T, TError>` copies its tag and payloads by value. Reference payloads keep their original object identities and stay rooted while live. Access the active payload through `Value` or `Error` and handle both states in a switch. The tag and two fields have private layout. Do not overlay them in FFI code.

For example, `struct Metric : IReader<int>` or `class Box<T> : IReader<T>` can implement `interface IReader<T> { T Read(); static abstract T Zero(); }`. Each closed interface has its own identity. The compiler checks unused generic declarations too.

## Positional record classes

A positional record is a reference type with a public constructor and a public property for each parameter. Declare it at file or namespace scope with `record` or `record class`. A record can serve as a compound dictionary key.

```csharp
using System;
using System.Collections.Generic;

var prices = new Dictionary<Product, int>();
var key = new Product("Books", 42);
prices.Add(key, 15);
var second = key with { Id = 43 };
prices.Add(second, 20);
Console.WriteLine(prices[new Product("Books", 42)]); // 15
Console.WriteLine(key.ToString()); // Product { Category = Books, Id = 42 }
var (category, id) = second;
Console.WriteLine(category + id); // Books43

public sealed record Product(string Category, int Id);
```

The generated properties have `init` accessors. A `with` expression evaluates the receiver once, checks it for null and makes a shallow copy. It evaluates assignments in source order on the copy. A new instance is created even for `key with { }`. A null receiver throws `NullReferenceException` before any initializer runs. Keep every member used in equality and hashing stable while the record is a dictionary key. Ordinary classes do not support `with`. User-defined structs use the value-copy rules above.

The constructor evaluates arguments from left to right. Use `==`, `!=` or the generated typed `Equals` method to compare values of the same record type. Two null references compare equal. A non-null record compares unequal to null. String properties compare by content. Floating-point properties use collection equality, so all NaNs compare equal and both signs of zero compare equal. Equal records produce equal `GetHashCode()` results. Do not persist hash codes or rely on a particular numeric result. Call `ToString()` explicitly for display. By default it lists positional properties followed by public fields and readable properties in declaration order. Null string values appear blank.

The preview accepts `bool`, `byte`, `int`, `uint`, `long`, `ulong`, `float`, `double`, `string` `string?`, enums, nested records and one-dimensional arrays of supported elements. A positional declaration can end with a semicolon or have a [member body](#generic-records-and-members). All supported record classes are effectively sealed.

## Positional record structs

Use a `record struct` for a small value that should copy on assignment or when passed by value. A positional parameter generates a public property with `get` and `set`. Add `readonly` to give every property an `init` accessor. In either form a property cannot be passed as `ref` or `out`. A variable holding the complete record struct can be passed by reference.

```csharp
using System;
using System.Collections.Generic;

var totals = new Dictionary<Product, int>();
var key = new Product("tea", 100);
var sale = new Sale(2, 125);
var copy = sale;
copy.Units++;
totals[key] = copy.Units * copy.Cents;
var larger = key with { Grams = 250 };
var (name, grams) = larger;
Console.WriteLine($"{name} {grams}g");              // tea 250g
Console.WriteLine(sale.Units);                     // 2
Console.WriteLine(totals[new Product("tea", 100)]); // 375

public readonly record struct Product(string Name, int Grams);
public record struct Sale(int Units, int Cents);
```

The positional constructor evaluates arguments left to right. An object initializer runs afterwards and may replace a positional value. Without an explicit parameterless constructor, both `new Sale()` and `default(Sale)` produce a zero-filled value, including `null` for any string properties. Record structs satisfy `struct` and `new()` constraints. They cannot satisfy a `class` constraint. An empty declaration such as `record struct Marker();` has a parameterless constructor and no `Deconstruct` method.

`with` takes a value snapshot before applying updates. The operators `==` and `!=`, typed `Equals` and `GetHashCode` use the same property comparisons as dictionary keys. String comparison uses content. Floating-point comparison treats all NaNs as equal and ignores the sign of zero. For a method call on a variable, the compiler locates the receiver before evaluating the arguments and reads it afterwards. A property returning a struct supplies a copy. Call `ToString()` explicitly for display.

Use the same supported property types as [record classes](#positional-record-classes). The preview also accepts [generic declarations and member bodies](#generic-records-and-members). It excludes interface lists, optional parameters and boxing. See the [JSON guide](json.md) for the subset of supported serialization types. The `abi --struct` command can check the layout of nonempty numeric record structs. The existing scalar-only native import rules still apply.

## Generic records and members

Give a positional record type parameters and use the closed type at the
call site. The compiler specializes each closed type for native code.

```csharp
using System;
using System.Text.Json;

var rows = new[] { new Row<string>("tea", 3), new Row<string>("rice", 7) };
var wire = JsonSerializer.Serialize(rows);
var copy = JsonSerializer.Deserialize<Row<string>[]>(wire);
Console.WriteLine(copy[0].Charge(5)); // 15
Console.WriteLine(copy[1].Bulk);      // True

public readonly record struct Row<T>(T Name, int Quantity)
{
    public bool Bulk => Quantity >= 6;
    public int Charge(int unitPrice) => Quantity * unitPrice;
}
```

The same syntax works for `record`, `record class` and mutable `record struct`.
A type parameter used as a positional property must resolve to a supported
scalar, string, enum, record or array. The [JSON contract](json.md#positional-records) has
a narrower set of property types. Different closed types are distinct.
An unconstrained `T?` can annotate a string reference. Substituting `int`
for that `T` still gives `int`. Nullable value types remain unsupported.

A body can supply instance and static methods, overloads, computed getters
and a `public override string ToString()` implementation. The default
display includes public instance getters after the positional properties.
A computed getter adds no storage. It does not participate in equality,
hashing or deconstruction. Mutable record struct methods can update their
positional properties. A call on a property value operates on a copy.

### Fields and constructors

An additional constructor must delegate with `: this(...)` and eventually
reach the positional constructor. Field initializers can read positional
parameters. They run once, before the delegating constructor bodies.
A `with` copy preserves the stored fields without rerunning initializers.
Deconstruction still returns only the positional values.

```csharp
public sealed record Account(int Id, string Name)
{
    public readonly string Source = "wire";

    public Account(int id) : this(id, "New account") { Source = "local"; }

    public bool Equals(Account? other) => other != null && Id == other.Id;
    public override int GetHashCode() => Id;
}
```

Mutable and readonly instance fields can be public, private or internal.
In a readonly record struct all instance fields must be readonly. An
explicit public parameterless struct constructor runs for `new S()`.
The expression `default(S)` and zero-initialized array elements still
bypass constructors and field initializers. Static fields, user-defined
record copy constructors, additional auto-properties and record inheritance
are outside this preview.

### Equality and nested values

By default all instance storage participates in equality and hashing,
including private fields. Nested records use typed equality. Array
properties use reference identity, so separately decoded arrays with
equal contents need an explicit element comparison. A `with` copy shares
those arrays. A cycle in a record graph can recurse indefinitely during
generated equality, hashing or display.

Supply typed `Equals` and `override int GetHashCode()` together to change
the key. Use `public virtual bool Equals(R? other)` for an unsealed record
class. Omit `virtual` for a sealed class or a record struct and use a
non-nullable parameter for the struct. Equal keys must have equal hash
codes. Keep custom methods consistent and avoid side effects. The
operators and collection lookups use the typed implementation. There
is no boxed `object.Equals` dispatch.

The [invoice journal](../examples/InvoiceJournal/README.md) uses this
account as a dictionary key after a nested JSON round trip. The
[order ledger](../examples/RecordStress/README.md) sends generic record
arrays between producers and a consumer. Both transfer JSON strings.
A channel does not share mutable record graphs between heaps.

## Deconstruction

Nonempty positional records provide a public `void Deconstruct` method with one `out` parameter per property in declaration order. An ordinary class can supply its own matching instance method. Flat statements can declare locals, assign existing names, mix the two and discard positions. The receiver is evaluated once. The method fills temporary outputs before any destination is assigned. If the method throws, the destination variables retain their previous values.

```csharp
using System;
var rows = new[] { new Reading("north", 3), new Reading("west", 5) };
(string station, long count) = rows[0];
(station, count) = rows[1];
foreach (var (name, _) in rows) Console.WriteLine(name);
record Reading(string Name, int Count);
```

Iteration variables are read-only. Both `var (_, n)` and `(int _, int n)` discard the first position even when a variable named `_` exists. In `(_, var n) = row`, a bare `_` writes to that variable when present. A `foreach ((_, var n) in rows)` loop therefore requires an unbound `_`, since it cannot assign an existing variable.

A deconstruction can be the single statement after an `if` or a loop without braces. Any new names are local to that statement. Nested deconstruction, extension deconstructors and member or index destinations are outside the preview.

## Tuple values

```csharp
using System;
var result = Pick(7);
var (value, index) = result;
(int number, long position) copy = result;
copy.number++;
Console.WriteLine(result.values + copy.Item1); // 15
static (int values, int indexes) Pick(int x) => (x, 0);
```

Use names or `Item1`, `Item2` and subsequent positions. The compiler can infer
names from simple names and member accesses. Assignment to a declared type uses
the destination names. Tuples are mutable values. Equal sequences of element
types share the same storage type. Names alone cannot distinguish overloads.
Tuple literals, positional equality, common implicit element conversions, flat
deconstruction and nested values are supported. Explicit `System.ValueTuple`
metadata, general nested deconstruction and arbitrary target-typed tuple literals
in overload resolution remain outside this preview.

## Inheritance

A class can extend one base class, followed by zero or more interfaces. A derived instance converts implicitly to its base classes and implemented interfaces. Each reference identifies the same object. The base constructor runs first. Use `: base(arguments)` to select it, or omit the initializer to call the parameterless base constructor.

```csharp
using System;

Animal pet = new Dog("Pip");
Console.WriteLine(pet.Speak());

abstract class Animal
{
    protected string Name { get; }
    protected Animal(string name) { Name = name; }
    public abstract string Sound();
    public virtual string Speak() => Name + " says " + Sound();
}

sealed class Dog : Animal
{
    public Dog(string name) : base(name) {}
    public override string Sound() => "woof";
    public override string Speak() => base.Speak() + "!";
}
```

This prints `Pip says woof!`. Calling `base.Speak()` selects the base implementation directly. Its call to `Sound()` still dispatches to `Dog`.

- An `abstract` class cannot be instantiated. A concrete subclass must implement every inherited abstract method.
- An `override` must match a virtual or abstract slot in name, parameters, accessibility and return type. Use `sealed override` to prevent further overrides or `sealed class` to disallow subclasses.
- A `protected` member is accessible in its declaring class and derived classes. In a derived class, access a protected instance member through `this`, `base` or a receiver of that derived type or a subtype. A `protected set` accessor restricts writes while keeping the getter accessible.
- Interface inheritance, explicit interface implementations, method hiding with `new`, virtual properties, custom accessors, static fields, declaration initializers and `this(...)` constructor chaining remain outside the subset.

## Passing arguments by reference

A `ref` argument must already have a value. An `out` argument can start unassigned. The callee must assign every `out` parameter on all normal returns, including a return through `finally`. An exception can leave the call before it assigns the output.

```csharp
int total = 10;
Counter.Add(3, ref total, out var previous);
System.Console.WriteLine(previous + " -> " + total);

static class Counter
{
    public static void Add(int amount, ref int total, out int previous)
    {
        previous = total;
        total += amount;
    }
}
```

This prints `10 -> 13`. Use `out int previous` to specify the type or `out previous` to reuse an existing variable. The modifier and storage type must match the parameter exactly. Mutable locals, parameters, fields and array elements can supply storage. Properties, collection indexers and read-only fields cannot. The caller evaluates each argument once, from left to right. Two arguments can refer to the same storage. Methods may overload by value versus by reference. Changing only `ref` to `out` does not distinguish two declarations. Reference returns, `ref` locals and `in` parameters are outside the preview.

### Discarding an output

Use `out _` when only the return value matters. Each discarded output gets a separate temporary of the parameter's type. The callee must still assign it on every normal return.

```csharp
using System;

Console.WriteLine(int.TryParse("42", out _)); // True
{
    int _ = 7;
    int.TryParse("42", out var _); // Discards the result.
    int.TryParse("43", out int _); // Discards an int.
    Console.WriteLine(_);          // 7
    int.TryParse("44", out _);     // Writes the existing variable.
    Console.WriteLine(_);          // 44
}
```

Bare `out _` follows ordinary name lookup first. A declared discard such as `out var _` or `out int _` always discards. The escaped spelling `@_` always names a variable. For example, `out var @_` declares a local named `_` that shadows a field throughout its block. An earlier `out _` in that block, even inside a nested block or lambda, then fails as a use before declaration.

An `out` local declared in a loop header is scoped to the loop. A declaration in a single statement after `if` or `else` stays in that branch. An untyped discard contributes no type argument to [generic inference](generic-inference.md). An explicit type must match exactly and can select an overload.

## Resource lifetimes and `[MustDispose]` linear RAII

Use `using var input = File.OpenRead(path);` to close a resource at the end of
its block, or `using (var input = File.OpenRead(path)) { ... }` for a shorter
lifetime. Both reference types and value `struct`s implementing `System.IDisposable`
work with `using` without boxing. Cleanup runs in reverse order, including
after exceptions and early returns. Use [`await using`](async-disposal.md)
with a resource implementing `System.IAsyncDisposable` to await its
`DisposeAsync()` before leaving the scope.

Decorate native handle structs (such as `System.Buffers.NativeArena` or custom wrappers) with `[System.MustDispose]` to enforce **compile-time linear RAII**:

- Every `[MustDispose]` local must be bound with `using`, explicitly disposed via `.Dispose()` on all reachable control-flow paths, returned to the caller, or moved via `.Move()`; leaking a handle reports `CSXX2034`.
- Reading, mutating, or disposing a handle after calling `.Move()` reports `CSXX2035` at compile time.

## Iterators (`yield return`) and async streams (`IAsyncEnumerable<T>`)

Methods returning `IEnumerable<T>` or `IEnumerator<T>` can use `yield return` and `yield break` to produce elements lazily, and `async` methods returning `IAsyncEnumerable<T>` combine `await` suspensions with `yield return` for consumption via `await foreach`:

```csharp
using System;
using System.Collections.Generic;
using System.Threading.Tasks;

static async IAsyncEnumerable<int> FetchPagesAsync(int count)
{
    for (int i = 1; i <= count; i++)
    {
        await Task.Delay(1);
        yield return i * 10;
    }
}

await foreach (int value in FetchPagesAsync(3))
{
    Console.WriteLine(value);
}
```

## Exceptions

Throw a `System.Exception` or a subclass. Its `Message` property contains the text supplied to the constructor. The first compatible `catch` runs. Put derived exceptions before their base types and an untyped `catch` last.

```csharp
using System;

try
{
    throw new Exception("declined");
}
catch (Exception error)
{
    Console.WriteLine(error.Message);
}
finally
{
    Console.WriteLine("complete");
}
```

Use `throw;` inside a handler to rethrow the original exception. A `finally` block runs on normal completion, on an exception and on a `return`, `break` or `continue` that exits the protected region. These control transfers cannot leave the `finally` block itself. Throwing a new exception during cleanup replaces a pending exception or return.

An unhandled exception prints its message to standard error and exits with code 1. The same handlers also catch [runtime faults](runtime-faults.md) such as array bounds violations and `throw null`. Allocation failures, console errors and some native failures can still bypass cleanup. Exception filters and stack traces are outside this preview. The [Payments project](../examples/Payments) combines a custom exception with virtual calls, dictionary lookup and reference parameters.

## Overloads

Methods and constructors can share a name when their parameter types or parameter counts differ. The return type, visibility, parameter names and `static` modifier do not distinguish signatures. The compiler checks the receiver and the conversions for every argument. It searches from the receiver type toward the base classes and ranks applicable methods at the first matching level. An override belongs to the level where its virtual method was first declared. At a given level the compiler prefers an exact match, then a more specific applicable type. If no candidate wins, `CSXX2008` reports an ambiguous call.

```csharp
Printer.Print(42);
Printer.Print("tea", 2);

static class Printer
{
    public static void Print(int total) => System.Console.WriteLine(total);
    public static void Print(string item, int count) => System.Console.WriteLine(item + " = " + count);
}
```

Overloads work in ordinary classes, generic classes and interfaces. Two declarations that produce the same signature after specialization are rejected. Generic and non-generic methods can share a name. See [generic overload selection](generic-inference.md#rules-in-the-preview). Named arguments, optional arguments and `params` are outside the subset.

The accelerator experiment also recognizes a scalar `value is T result`
when `T` has the `struct` constraint. The specialization checks exact type
identity and evaluates the subject once. A `float` fails an `int` pattern
even when the value could be converted exactly. This supports
`Tensor.item<float>()` without boxing.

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

Static and instance methods, including virtual methods and methods on invariant interfaces, can declare type parameters. Supported `where` clauses include reference and value type bounds, `new()`, class, interface and type parameter bounds. Interfaces and delegates can use `in` and `out` variance on reference arguments. The compiler infers type arguments from ordinary values, array elements, reference arguments, constructed types and typed delegate inputs and outputs. You can supply explicit arguments to resolve missing bounds. Each used combination has its own native specialization. See [generic methods and inference](generic-inference.md) for the exact rules and limits.

```csharp
int[] values = [42, 7];
System.Console.WriteLine(Items.First(values));

static class Items
{
    public static T First<T>(T[] items) => items[0];
}
```

A generic body must type-check using its declared constraints. An unconstrained `T` supplies no arithmetic operations or fields. The compiler checks unused definitions too.

## Enums, delegates and queries

A namespace-level [enum](enums.md) is a distinct value type backed by `int` or `long`. Members support constant initializers, explicit casts, bitwise flag operations and formatting.

A [delegate](functions.md#delegates) is a callable reference. Named delegate declarations, `Func`, `Action`, `Predicate` and `Comparison` accept method groups and compatible synchronous lambdas. A captured local can outlive the call that created it. Multicast calls preserve registration order. Captures remain subject to the [task isolation rules](tasks.md).

Import `System.Linq` for [query expressions and method syntax](functions.md#linq-to-objects) on vectors, lists and native sequences. `Where`, `Select` and `SelectMany` are deferred. `OrderBy` with `ThenBy` caches sort keys per enumeration. `GroupBy` and joins use a hash lookup. Query syntax includes `let`, `join`, `group` and continuations with `into`. `ToList`, `ToArray` and `ToDictionary` materialize their input immediately.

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
int total = 0;
foreach (var (_, quantity) in counts) total += quantity;
Console.WriteLine(total);
```

This prints `2` and `3`. A dictionary yields key/value pairs. Use `foreach (var (key, value) in counts)` to bind both fields, or discard one with `_`. Run the [Collections example](../examples/Collections) to count command-line arguments. The [stock ledger](../examples/StockLedger) combines dictionary deconstruction with record keys and value-type updates.

| Type | Supported operations |
| --- | --- |
| `List<T>` | Empty or capacity constructor, `Count`, indexer, `Add`, `Insert`, `Remove`, `RemoveAt`, `Contains`, `IndexOf`, `Clear` and `ToArray` |
| `Dictionary<TKey, TValue>` | Empty or capacity constructor, `Count`, indexer, `Add`, `TryAdd`, `TryGetValue`, `Remove`, `ContainsKey` and `Clear` |
| `KeyValuePair<TKey, TValue>` | Default or two-argument constructor, read-only `Key` and `Value`, `Deconstruct(out TKey key, out TValue value)` and flat deconstruction |

- Lists preserve insertion order. `Remove` deletes the first equal item and returns whether it found one. `IndexOf` returns `-1` on a miss. `ToArray` makes a new array with a shallow copy of each item.
- A dictionary indexer assignment inserts or replaces a value. `TryAdd` returns `false` on a duplicate and keeps the original value. `Add` rejects a duplicate. `Remove` returns `false` on a missing key. Both `new Dictionary<string, int> { { "tea", 2 } }` and `new Dictionary<string, int> { ["tea"] = 2 }` work. The first calls `Add` and the second uses the indexer.
- An indexer evaluates its receiver and key once. A struct-valued item is a copy. To change its fields, update a local copy and write it back.
- `foreach` captures the collection reference once. Lists yield elements. Dictionaries yield `KeyValuePair<TKey, TValue>` values in unspecified order. Modifying a list or adding or removing dictionary entries during iteration raises `InvalidOperationException` at the next iteration check. Replacing an existing dictionary value is supported.
- Strings compare by contents. Ordinary classes and arrays compare by identity. Structs and positional records compare field by field, including embedded references. Collection equality treats all floating-point NaNs as equal and both signs of zero as equal. A list can store null references. Dictionary keys must be non-null.
- Negative capacities, invalid list indices, duplicate `Add` calls, null keys and missing-key reads raise [typed exceptions](runtime-faults.md). Use `TryAdd` when a duplicate is expected. For a lookup, `map.TryGetValue(key, out var value)` returns `true` and writes the matching value on a hit. A miss returns `false` and writes the default value of `TValue`, even when the destination previously held another value. Custom comparers are outside this preview. See the [sequence guide](functions.md#linq-to-objects) for LINQ operators.

## Standard library

Use `using System;` and `using System.IO;` for short names or spell out the qualified names.

| API | Behavior |
| --- | --- |
| `Console.ReadLine()` | Read a line, excluding its terminator. Return `null` at end of input. |
| `Console.Write(value)`, `Console.WriteLine(value)` | Write text or a scalar to standard output. `WriteLine()` also works. |
| `Console.Error.Write`, `Console.Error.WriteLine` | Send the same forms to standard error. |
| [`File.Open`, `File.OpenRead`, `File.Create`, `File.OpenWrite`, `MemoryStream`](streams.md) | Seekable streams. `File.Open(path, FileMode.CreateNew)` exclusively creates a new file. |
| [`ReadAsync`, `WriteAsync`, `CopyToAsync`, `FlushAsync`](streams.md#asynchronous-transfers) | Await transfers before reusing a buffer. File operations use the file worker pool. |
| [`File.ReadAllBytes`, `File.WriteAllBytes`](streams.md) | Read or write a complete `byte[]`. The `Async` variants accept an optional cancellation token. |
| [`Channel<T>`](channels.md) | Use `System.Threading.Channels` to exchange supported values with asynchronous reads, writes, cancellation and completion. |
| [`BlockingCollection<T>`](bounded-queue.md) | Limit queued items, attempt a transfer immediately or wait synchronously with an optional timeout and cancellation token. |
| [`ConcurrentQueue<T>`](concurrent-queue.md) | Share a FIFO queue of scalars, enums or strings with workers using `System.Collections.Concurrent`. |
| [`File.ReadAllTextAsync`, `File.ReadAllLinesAsync`](file-async.md) | Read UTF-8 text or a string array with an optional cancellation token. |
| `File.WriteAllTextAsync`, `File.AppendAllTextAsync`, `File.WriteAllLinesAsync`, `File.AppendAllLinesAsync` | Queue a UTF-8 write or append. Line operations take a `string[]` and use the host newline. |
| `File.Exists`, `File.ReadAllText` | Query a file or read UTF-8 text. Reading strips an initial UTF-8 BOM. |
| `File.WriteAllText`, `File.AppendAllText` | Overwrite or append UTF-8 text without adding a newline. |
| [`Stopwatch.GetTimestamp()`, `Stopwatch.Frequency`](tasks.md#measure-elapsed-time) | Monotonic ticks and ticks per second as `long` in `System.Diagnostics` |
| `int.Parse`, `long.Parse`, `float.Parse`, `double.Parse` | Parse numeric text using the runtime's locale-independent default. Floating-point parsing accepts `NaN` and `Infinity` with an optional sign and ignores case. C spellings such as `inf`, `NaN(123)` and hexadecimal floats raise `FormatException`. |
| `Math.Sqrt`, `Math.Abs`, `Math.Min`, `Math.Max` | Compute a square root, magnitude or numeric extremum. |

An [exception handler](#exceptions) can recover from malformed numeric input, missing files and invalid UTF-8 file contents. See [runtime faults](runtime-faults.md) for exception types and the remaining fatal errors. Formatting and parsing do not implement .NET culture settings.

## Text processing

Interpolated strings `$"..."` and their verbatim forms `$@"..."` and
`@$"..."` evaluate expressions left to right using the existing text
conversions for strings, numbers, booleans and null. Double literal braces
as `{{` and `}}`. Inside verbatim strings double quotes to escape them.

An optional comma introduces a minimum field width. A positive width pads
on the left, a negative width pads on the right and zero leaves the text
unchanged. Padding uses spaces. Each expression runs once. Longer values
are never truncated. A null value contributes an empty string before padding.

```csharp
string name = "Io";
int count = 7;
System.Console.WriteLine($"[{name,-6}|{count,4}]"); // [Io    |   7]
System.Console.WriteLine($"[{"🚀",4}]");             // [  🚀]
```

Widths count UTF-16 code units like `string.Length`. The rocket uses two
units. Screen columns can differ. Use a compile-time integer expression
such as `2 + 3` whose result fits the supported range of −32767 to 32767.
Variable widths and larger magnitudes produce `CSXX2009`.

An optional format follows the expression or width. The compiler uses the
numeric `ToString` formatter before applying alignment.
For `byte`, `int`, `uint`, `long` and `ulong`, decimal precision counts digits without the sign.
Negative hexadecimal values keep the original integer width.

```csharp
int number = 42;
System.Console.WriteLine($"{number:X8}");       // 0000002A
System.Console.WriteLine($"[{-number,8:D5}]"); // [  -00042]
System.Console.WriteLine($"[{number,-6:x4}]"); // [002a  ]
```

Use `G` or `g` for the default decimal representation. Use `D` or `d` for
decimal and `X` or `x` for uppercase or lowercase hexadecimal. Decimal and
hexadecimal formats accept an optional minimum precision from 0 through 99.

Use `N` or `n` with those integers, `float` or `double` for invariant
number formatting. Groups of three digits use a comma and the decimal
point is a period. The precision sets the number of fractional places,
from 0 through 99, with a default of two. Rounding occurs before grouping.

```csharp
System.Console.WriteLine($"{1234:N2}");        // 1,234.00
System.Console.WriteLine($"{999.5:N0}");       // 1,000
System.Console.WriteLine($"[{-1234,12:n1}]");  // [    -1,234.0]
```

The compiler checks the literal format and reports `CSXX1002` for unsupported
formats such as `C2`, `G3` or `X100`. A format applied to an incompatible
type produces `CSXX2007`. See [numeric formatting](numerics.md#library-and-native-code)
for dynamic formats. Culture selection, custom patterns, raw interpolation
and custom handlers remain unsupported.

```csharp
string record = " 12 :: Publish release ";
string[] fields = record.Split("::");
if (fields.Length == 2 && int.TryParse(fields[0].Trim(), out var id))
{
    System.Console.WriteLine("#" + id + " " + fields[1].Trim());
}
```

This prints `#12 Publish release`. The operations below preserve embedded NUL bytes in string data.

| API | Behavior |
| --- | --- |
| `s.Trim()` | Remove leading and trailing Unicode whitespace. |
| `s.Contains(value)` | Case-sensitive ordinal search. An empty string matches every string. |
| `s.Replace(oldValue, newValue)` | Replace non-overlapping occurrences from left to right. A null replacement removes matches. The old value must be nonempty. |
| `s.IndexOf(text)`, `s.StartsWith(text)`, `s.EndsWith(text)` | Ordinal comparisons. String indices count UTF-16 code units. The overloads take a single string. |
| `int.Parse(bytes)`, `int.TryParse(bytes, out int n)`, `Utf8Parser.TryParse(bytes, out int n, out int used)` | Parse a whole decimal field or a prefix from a byte span. See [UTF-8 parsing](utf8-parsing.md) for signedness, delimiters and other integer types. |
| `s.Substring(startIndex)`, `s.Substring(startIndex, length)` | Select a slice by UTF-16 code units. Out-of-range indices and boundaries inside a surrogate pair raise `ArgumentOutOfRangeException`. |
| `s.Split(separator)` | Split on one string, preserving empty fields. A null or empty separator yields a single element. |
| `string.Join(separator, values)` | Combine the elements of a `string[]`. Null elements and a null separator contribute empty strings. |

`int.TryParse(text, out value)` and `long.TryParse(text, out value)` accept signed decimal integers with optional surrounding ASCII whitespace. They return `false` and assign zero on null, malformed input, embedded NUL or overflow. They support the same `out` declarations and storage checks as user methods.

## JSON

Import `System.Text.Json`. Use `JsonDocument.Parse(text).RootElement` to navigate a document, `JsonSerializer.Deserialize<int[]>(text)` to read a typed array or `JsonSerializer.Serialize(value)` to produce JSON. Catch `JsonException` for malformed input and invalid element access. The [JSON guide](json.md) lists supported types, read-only indexers, duplicate key behavior and limits.

## Native tasks

Import `System.Threading.Tasks` to use `Task` and `Task<T>`. Calling a static `async` method queues the entire body with copied scalar and string arguments or a [cooperative cancellation token](tasks.md#cooperative-cancellation). `Task.Run(Worker.Method)` starts a named, parameterless static method. [Worker closures](tasks.md#worker-closures) support block and expression lambdas, including `async`, with scalar, string, scalar array and cancellation captures. Use `Interlocked.Increment(ref n)` for a counter written by multiple workers. Native threads are reused with a private heap per job. Start several tasks before waiting to allow them to overlap.

Use `await` at top level or inside an `async` method. On a pending task it suspends the method and releases its worker. Top-level code and `async Main` resume on the initial thread. Other continuations can move between workers. `Task.Delay` schedules a timer. `Thread.Sleep` blocks a thread, and `.Wait()` and `.Result` wait synchronously. A `Task<T>` yields a `T` or propagates the original exception. Read the [task guide](tasks.md) for thread limits, heap ownership, cleanup and unsupported forms.

[`Task.WhenAll` and `Task.WhenAny`](task-composition.md) accept positional tasks, task arrays, collection expressions, lists and enumerable sequences. A homogeneous `Task<T>` group returns `Task<T[]>` for all results or `Task<Task<T>>` for the winning handle. Mixed results use the non-generic overloads. Await the winner separately to observe its result or exception. The [BatchReport example](../examples/BatchReport/README.md) combines these operations with [file I/O](file-async.md).

## HTTP client

Import `System.Net.Http` to make synchronous or [asynchronous requests](http-async.md). The [Http example](../examples/Http/Program.csxx) accepts a URL and an optional JSON string. This example expects the destination in `args[0]`.

```csharp
using System;
using System.Net.Http;
using System.Text;

if (args.Length != 1) return 2;
try
{
    var client = new HttpClient();
    client.TimeoutMilliseconds = 5000;
    var request = new HttpRequestMessage(HttpMethod.Post, args[0]);
    request.Content = new StringContent("{\"ready\":true}", Encoding.UTF8, "application/json");
    var response = client.Send(request);
    Console.WriteLine(response.StatusCode);
    Console.WriteLine(response.Body);
    if (!response.IsSuccessStatusCode) return 1;
    return 0;
}
catch (HttpRequestException error)
{
    Console.Error.WriteLine(error.Message);
    return 1;
}
```

- `Send(request)` follows the synchronous [HttpClient.Send](https://learn.microsoft.com/en-us/dotnet/api/system.net.http.httpclient.send?view=net-10.0) calling style. CSharpX adds `client.Get(url)` and `client.Post(url, content)` as shortcuts. The supported methods are `HttpMethod.Get`, `HttpMethod.Post`, `HttpMethod.Put` and `HttpMethod.Delete`.
- `HttpRequestMessage.BearerToken` sets a credential for that request. A null value omits the Authorization header. Authenticated requests require HTTPS except for literal IPv4 loopback tests. See [bearer authentication](http-async.md#bearer-authentication).
- `StringContent` accepts a UTF-8 string and an optional media type; `ByteArrayContent` accepts a `byte[]` payload (defaulting to `application/octet-stream`) for arbitrary binary uploads (`PostBytesAsync`, `PutBytesAsync`, or `request.BinaryContent`).
- `HttpResponseMessage` exposes integer `StatusCode`, text `Body`, raw `byte[] RawBody` (set `client.AllowBinaryResponse = true` or call `GetBytes` / `GetBytesAsync` for non-UTF-8 responses), and `IsSuccessStatusCode` (200 through 299). Call `EnsureSuccessStatusCode()` to return the same response on success or throw `HttpRequestException` otherwise.
- `client.MaxResponseContentBufferSize` defaults to `8,388,608` (8 MiB) and is configurable up to `int.MaxValue` (`2,147,483,647` bytes, ~2 GiB) for large artifact downloads. Transport errors, invalid URLs, timeouts, invalid UTF-8 (when binary responses are not enabled), and responses exceeding `MaxResponseContentBufferSize` throw `HttpRequestException`.
- `TimeoutMilliseconds` must be positive and defaults to 30000. The request deadline starts at submission and covers reading the response. The preview has no streaming, custom headers or automatic retries by CSharpX.
- `GetAsync(url)`, `PostAsync(url, content)`, `PutAsync(url, content)`, `DeleteAsync(url)` and `SendAsync(request)` return `Task<HttpResponseMessage>`. Each also accepts a trailing `CancellationToken`. One completion loop drives libcurl multi or asynchronous WinHTTP. Outstanding transfers require no compute worker. A synchronous system resolver can still block a libcurl loop. See the [concurrent HTTP example](tasks.md#http-and-json).

macOS and Linux applications link libcurl. On Ubuntu, install `libcurl4-openssl-dev` when building them. Windows applications link WinHTTP. The client is compiled into programs that use the HTTP library. Source checking and unrelated applications do not need the HTTP development libraries.

## PostgreSQL

`System.Data.Postgres` provides [native connections and transactions](postgres.md)
via libpq. Lease a connection per operation. Use `await using`,
`OpenAsync` and the async command and transaction overloads for nonblocking
database I/O and cancellable pool waits. Await each operation before reusing
a lease. Synchronous calls remain available.

## HTTP server

`System.Net.HttpListener` handles HTTP/1.1 GET, POST, PUT, PATCH, DELETE, HEAD, and OPTIONS on `127.0.0.1` (`Start(port)`) or explicit IPv4/IPv6 interfaces (`Start("0.0.0.0", port)` / `Start("::", port)`).
Use [StartHttps](http-server.md#https) for OpenSSL 3 TLS and the [routing middleware](middleware.md)
for bearer checks and JSON access logs.
Set `MaxConnections` (1–65,536 active slots, default 16), `KeepAlive` (default `false`), `MaxRequestBodyBytes` / `MaxResponseBodyBytes` (default 8 MiB, configurable up to `int.MaxValue` ~2 GiB), and `MaxBufferedBytes` before starting.
Incoming `Transfer-Encoding: chunked` request bodies are reassembled automatically, and `HttpResponseStream` (`StartChunkedAsync`, `StartStreamAsync`, `SendStreamAsync`, `SendFileAsync`) streams arbitrary gigabyte downloads in 64 KiB chunks without buffering in memory. See the [HTTP server guide](http-server.md) for framing, SSE, WebSockets, timeouts, and error handling.

The [routing library](routing.md) binds path templates and query parameters to
delegates. The [notes service](../examples/StoreApi/README.md) stores revisions using
`System.Data.Sqlite`. See the [database guide](sqlite.md) for parameter binding,
connections, transaction handling and result limits.

## Storage and native calls

Locals have function storage. The entry point and each worker job own separate nonmoving mark-and-sweep heaps for dynamic strings, arrays, task handles and class instances, including cyclic graphs. The runtime transfers reachable results and exceptions after a worker finishes. String literals reside in read-only storage. Allocation requests a collection once the heap crosses its threshold. The runtime handles pending requests at the next loop header that can allocate, including through callees. Local reference slots can keep objects live until the function returns. Straight-line code and recursion without such a loop may grow the heap until a later collection or process exit.

```csharp
int count = 41;
unsafe
{
    int* p = &count;
    *p += 1;
}
System.Console.WriteLine(count);
```

Inside an `unsafe` block, an explicitly typed pointer local can hold `null`, an unmanaged address or typed `stackalloc` storage. A declaration such as `int* p;` requires assignment on every reachable path before a read, including an indirect store through `*p`. Use `p = q`, `p += n`, `*p++` and `end - p` on typed pointers. Pointer subtraction requires identical element types and returns a signed `long` count of elements. `void*` has no element stride. A local address may not escape its declaring block through pointer assignment or return. The conservative origin analysis combines branches and loop iterations. Raw pointer casts, external calls and memory reached indirectly remain the programmer's responsibility. See [native ABI](native-abi.md) and [stack storage](byte-views.md#stack-storage-and-lifetimes).

The [Native example](../examples/Native) binds `[DllImport("__Internal")] public static extern double Scale(double value, int factor);` to a linked C function. Import `System.Runtime.InteropServices` and list the C file in `NativeCompile`. The C implementation must match the declaration. Use `int32_t`, `uint32_t`, `int64_t`, `uint64_t`, `float` and `double` for numeric arguments and results, or `void` for a function with no result. Include `<csxx.h>` in the C implementation so Clang checks its signature. Use `csxx emit-header` to inspect the declarations and `csxx abi --struct Name` for a separate [C and LLVM record layout check](native-abi.md). Definitions without the header still require independent verification. Only build and run trusted native code. This preview does not load dynamic libraries.

## Projects and tests

```xml
<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <AssemblyName>App</AssemblyName>
    <LangVersion>14.0</LangVersion>
    <MemoryProfile>Managed</MemoryProfile>
    <TargetCpu>native</TargetCpu>
  </PropertyGroup>
  <ItemGroup>
    <ProjectReference Include="../MathKit/MathKit.csxxproj" />
    <CsxxLibReference Include="../Prebuilt/Core.csxxlib" />
    <SourceGenerator Include="../Generators/SchemaGen.csxx" />
    <NativeCompile Include="scale.c" />
  </ItemGroup>
</Project>
```

The property and item groups are optional (`<RuntimeProfile>` is an alias for `<MemoryProfile>Managed|Hybrid|Freestanding|Kernel</MemoryProfile>`, and bare-metal projects may also set `<LinkerScript>kernel.ld</LinkerScript>`). A project defaults to an executable named after the manifest. The compiler discovers `.csxx` files recursively, excluding hidden directories, symlinks, `bin`, `obj` and nested project directories. `<SourceGenerator>` items run deterministically during compilation (from `.csxx` source or sandboxed `wasm32-wasip1` `.wasm` modules) and emit SHA-256-cached `obj/generated/*.g.csxx` files, while `<CsxxLibReference>` loads embedded sources and their compilation options from [preview bundles](packages.md#preview-library-bundles-csxxlib) produced by `csxx build --emit-csxxlib`. Local item paths are relative to the declaring manifest. The loader does not run MSBuild. [Source packages](packages.md) use an exact version and SHA-256. Only explicit `add` and `restore` operations can fetch remote content.

The accelerator experiment supports `using static` and `global using static` for
visible static methods on source-defined, non-generic classes and structs.
For example, `using static TorchSharp.torch;` brings `randn` and `matmul` into
scope. Overload resolution considers imported methods in the nearest matching
scope. Locals and enclosing members take precedence. A non-generic class can
declare public non-generic static classes. Access them as `torch.nn` or import
`torch` statically to use `nn` directly. Nested instance types, private types,
static fields and compiler built-ins such as `System.Math` remain outside this subset.

`csxx new classlib -o MathKit` (or `csxx new --lib MathKit`) creates a source library, while `csxx new console` creates a console application (`--use-program-main` generates an explicit `Program.Main` class instead of top-level statements). Projects created with `csxx new` enable `<ImplicitUsings>enable</ImplicitUsings>` and `<Nullable>enable</Nullable>`, and source files also support `global using` directives and top-level helper functions. Use `csxx add App reference MathKit/MathKit.csxxproj` (or `csxx add MathKit/MathKit.csxxproj --project App`) to insert a reference, `csxx publish` to stage a release binary, and `csxx watch` to rebuild on file changes. The CLI resolves arguments from the working directory. Referenced projects require `OutputType` set to `Library`. Transitive references are compiled together. Namespaces distinguish their types. Shared dependencies are loaded once. Cycles and duplicate direct references are errors. Libraries can be checked and tested independently.

`csxx test` finds non-generic `public` or `internal` static parameterless `bool` methods named `Test...` in non-generic classes in the selected project. For example, `public static bool TestAdd() => Add(19, 23) == 42;`. A separate `.tests` executable runs them without invoking the application's entry point or discovering tests in dependencies. Each test prints `PASS` or `FAIL`. A false result fails the suite after the remaining tests run. An empty suite or invalid test signature is a diagnostic. An uncaught exception terminates the test process.

## Compatibility policy

This is a preview. The source subset, runtime ABI, project schema, diagnostics and SDK layout may change. `LangVersion` identifies the syntax baseline. It does not select a .NET runtime. Rebuild applications and all referenced sources with the same compiler. A stable specification, versioned compatibility guarantees and a supported binary ABI remain [roadmap items](design.md#roadmap).
