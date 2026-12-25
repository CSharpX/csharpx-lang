# Generic methods and type inference

CSharpX infers method type arguments from call arguments. Static methods, instance methods, virtual and abstract members, overrides and methods on invariant interfaces can declare type parameters, including methods inside generic classes. Type names such as `Box<int>` still require explicit arguments.

```csharp
using System;

var xs = new[] { 21, 42 };
Console.WriteLine(Example.Last(xs));
Console.WriteLine(Example.Select(1, 5000000000L));
Example.Put(42, out var answer);
Console.WriteLine(new Box<int>().Pick(answer, "ready"));

static class Example
{
    public static T Last<T>(T[] items) => items[items.Length - 1];
    public static T Select<T>(T left, T right) => right;
    public static void Put<T>(T input, out T result) { result = input; }
}

class Box<T>
{
    public U Pick<U>(T first, U second) => second;
}
```

The program prints 42, 5000000000 and ready on separate lines. `Last(xs)` infers `int`. Both arguments of `Select` contribute a type. The result is `long` because the first argument widens to the second argument's type. The receiver in the last call fixes `T` to `int` and the second argument fixes `U` to `string`.

## Rules in the preview

* A value parameter of type `T` contributes a lower bound. Its argument must convert implicitly to the inferred type. The compiler considers types from the bounds and picks a viable candidate that accepts every other viable candidate. A derived class and its base can infer that base. Two sibling classes alone do not introduce their parent as a candidate.
* An array, rectangular array, task or constructed parameter supplies its component types recursively. CSharpX uses exact bounds for arrays, tasks and invariant type arguments. A covariant reference parameter preserves the direction of a bound. A contravariant parameter reverses it, so an upper bound requires an implicit conversion from the inferred type to the argument type. For `Read<T>(ISource<T> source)`, a class that implements `ISource<int>` contributes `int`. A class implementing multiple different constructions of that interface supplies no unique bound through it.
* A vector or `List<T>` argument supplies an element bound for an `IEnumerable<T>` parameter. This can determine the input type of a second argument such as `Func<T, int>`. The compiler keeps the original argument available to overloads with different collection types.
* `ref` and typed `out` arguments require the exact storage type. A typed discard such as `out int _` supplies an exact bound. A bare `default`, `null`, `out var` declaration or [untyped discard](language.md#discarding-an-output) supplies no bound. A second argument can still determine the type. An assignment target or return type alone cannot.
* Each overload is considered separately. An ordinary method wins over a generic method with identical applicable parameter types. Among generic overloads with the same substituted parameter types, a more specific parameter such as `T[]` can win over `T`. A call with explicit type arguments only considers generic methods of the requested arity.
* A typed delegate parameter can supply its input and result types. The compiler uses already known arguments and explicitly typed lambda parameters to establish inputs, then infers outputs from lambda bodies and method groups. In `Map(5, x => x + 1)` with parameters `T input, Func<T, U> transform`, both `T` and `U` become `int`. The output of one lambda can supply the input of another in the same call. When several `Func` candidates have the same inputs and distinct results, the compiler can use the lambda or method group result to choose an overload.
* Type arguments can include numeric scalars, Boolean values, strings, enums, structs, classes, interfaces, arrays, matrices and tasks. Other checks still apply to each concrete use. For example, a mutable object cannot become a cross-worker argument just because an async method accepts `T`.

## Collection arguments and competing delegates in 0.18

```csharp
using System;
using System.Collections.Generic;

Console.WriteLine(Pick.First([1, 2L], n => n + 5));
Console.WriteLine(Pick.First(["Ada", "Ken"], name => name.Length));
Console.WriteLine(Pick.Last([1, 2, 3], n => n * 4));
Console.WriteLine(Pick.Read(x => x.Length));
Console.WriteLine(Pick.Read(x => x * 2));

static class Pick
{
    public static U First<T, U>(T[] items, Func<T, U> map) => map(items[0]);
    public static U Last<T, U>(List<T> items, Func<T, U> map) => map(items[items.Count - 1]);
    public static int Read(Func<string, int> read) => read("three");
    public static int Read(Func<int, int> read) => read(11);
}
```

The program prints `6`, `3`, `12`, `5` and `22` on separate lines.
The first call infers `long` from both elements before typing the lambda.
Only the string overload supports `x.Length`. Only the integer overload
supports `x * 2`.

* In a method argument, each element of `[a, b]` contributes a lower bound
  to an array parameter `T[]`. If a single `List<T>` or `IEnumerable<T>`
  target is determined, the compiler can also construct the list or adapt
  the array to a sequence. The elements execute once in source order.
* `[]`, `[null]` and `[default]` alone cannot determine `T`. Another
  argument or an explicit type argument can provide the missing type.
  A bare `T` parameter does not infer an array from `[1, 2]`.
* An explicitly created `new int[] { 1 }` fixes the element of `T[]` to
  `int`. The collection argument `[1]` allows a `long` argument elsewhere in the
  call to widen the inferred element type.
* A lambda returning `long` can widen a lower bound from a numeric argument
  or another lambda. For `F<T>(T seed, Func<T> factory)`, `F(1, () => 2L)`
  infers `long`. A lambda input that already requires `T` fixes it first.
  With `Func<T, T>`, `F(1, x => 2L)` consequently fails.
* An inferred `out var` supplies its type to later calls. This also applies
  to `ChannelReader<T>.TryRead(out var item)`. Definite assignment and
  lambda capture restrictions still apply.

The compiler can use nested calls, overloaded method groups and custom
delegate results such as `Box<U>` as evidence. When input types differ,
it checks a local copy of the body for each candidate. These checks emit
no executable code. The compiler ranks applicable targets by their
conversions and closed parameter shapes. If no unique delegate target
emerges, use an explicitly typed lambda or assign a typed delegate first.

## Inherited overloads and collection targets in 0.19

The compiler considers methods declared on the receiver and its base
classes. It substitutes the type arguments of each base class separately.
An applicable method on a more derived class wins before conversions are
compared within a class. For an override, the original virtual declaration
participates in overload selection and the receiver determines the
implementation at run time.

```csharp
using System;
using System.Collections.Generic;
using System.Linq;

var reader = new Reader();
var words = new List<string> { "one", "second" };
Console.WriteLine(reader.Read(words, word => word.Length));
Console.WriteLine(reader.Read(["one", "second"], word => word.Length));

class Source<T>
{
    public R Read<R>(IEnumerable<T> values, Func<T, R> map) => map(values.First());
}
class Reader : Source<string>
{
    public R Read<R>(string[] values, Func<string, R> map) => map(values[1]);
}
```

The list selects the inherited sequence overload and prints `3`. The
collection expression can become an array and selects the method on
`Reader`, which prints `6`. If the overloads are declared on the same
class, a direct conversion to `T[]` or `List<T>` can beat adaptation to
`IEnumerable<T>` with the same element type. A tie between `T[]` and
`List<T>` needs a typed argument. An adapter wraps the original source
once. It can widen the resulting sequence for reference elements.

Method groups can use an inherited overload or a closed static receiver
such as `Writer<int>.Echo`. Nested calls inside an overloaded lambda can
themselves select a delegate. For example, given `Measure(Func<int, int>)`
and `Measure(Func<string, int>)`, the expression
`Measure(x => x.Length + Measure(y => y.Length))` selects the string
overload twice. The compiler checks the candidate bodies on temporary
copies. Captured side effects run only in the chosen delegate at invocation.

## Sequence results in 0.24

A lambda or method group returning an array or `List<U>` can supply the
element type of a delegate result declared as `IEnumerable<U>`. A later
argument can establish the input of an earlier lambda.

```csharp
using System;
using System.Collections.Generic;
using System.Linq;

Console.WriteLine(Steps.Chain("blue", n => n * 2, s => new[] { s.Length }));
Console.WriteLine(Steps.Chain(7, s => s.Length, Steps.Words));

static class Steps
{
    public static R Chain<T, U, R>(T input, Func<U, R> read, Func<T, IEnumerable<U>> make)
        => read(make(input).First());
    public static List<string> Words(int value) => new List<string> { "word" };
}
```

The first call prints `8`. The array result fixes `U` to `int`, which
lets the compiler type `n => n * 2`. The second call prints `4`. The
method group returns a list of strings, so `s` is a string. Inference
inspects the source without running either delegate. The chosen callback
adapts its result to a sequence when invoked. A competing overload that
accepts the exact array or list result can still win.

The [matching cases](../tests/compatibility/match/sequence_outputs.csxx)
also cover a custom delegate, a generic method group and an array changed
between enumerations. [Conflicting value elements](../tests/compatibility/reject/sequence_output_conflict.csxx)
and [failed constraints](../tests/compatibility/reject/sequence_output_constraint.csxx)
produce CSXX2014. This conversion applies to the result expression.
For an existing `Func<int, int[]>` variable named `f`, use `n => f(n)`
when the target expects `Func<int, IEnumerable<int>>`. The preview does
not adapt a previously constructed delegate across these types.

## Constraints and dispatch

Constraints apply to classes, structs, interfaces, delegates and methods. Every explicit or inferred type argument must satisfy its declaration. A failed method constraint removes that overload from consideration. A constraint alone supplies no type argument for a call such as `Make()`.

```csharp
using System;

IReader reader = new Increment();
var value = Factory.Make<Counter>();
value.Number = 41;
Console.WriteLine(reader.Read(value));

interface IValue { int Read(); }
class Counter : IValue
{
    public int Number;
    public int Read() => Number;
}

interface IReader { int Read<T>(T value) where T : IValue; }
abstract class Reader : IReader
{
    public abstract int Read<U>(U value) where U : IValue;
}
class Increment : Reader
{
    public override int Read<V>(V value) => value.Read() + 1;
}

static class Factory
{
    public static T Make<T>() where T : class, new() => new T();
}
```

The example prints 42. The override inherits the base declaration's bound. A method implementing an interface must declare matching constraints. Parameter names can differ across declarations.

* `class` requires a reference type and `struct` requires a value type. A `struct` bound also permits `new T()`.
* `new()` requires a value type or a concrete class with a public parameterless constructor. It comes last. For a value type, `new T()` produces its default value.
* A class or interface bound exposes its accessible members. Constructed and recursive bounds such as `where T : ICompare<T>` are supported. The class bound comes first, before interface bounds.
* `where T : U` permits an identity or nominal reference conversion from `T` to `U`. A circular pair such as `where T : U where U : T` fails.

### Equality on type parameters

For two operands of the same type parameter `T` with `where T : class`, `==` and `!=` compare references. Specialization preserves this choice for records and strings. Operands declared as a concrete record type or `string` retain value equality, including inside a generic method. List membership and dictionary lookup keep their collection equality rules.

```csharp
using System;

var key = new Key(42);
var copy = key with { };
Console.WriteLine(key == copy);             // True
Console.WriteLine(Compare.Same(key, copy)); // False
Console.WriteLine(Compare.Same(key, key));  // True

record Key(int Id);
static class Compare
{
    public static bool Same<T>(T left, T right) where T : class => left == right;
}
```

The compiler checks the open declaration even for unused generic methods. An unconstrained comparison of two `T` operands reports `CSXX2007` even if every call passes a record.

| Declaration | Comparison | Behavior |
| --- | --- | --- |
| `T` without a constraint | `value == null` or `null != value` | References can be null. Non-nullable values always compare unequal to null. The operand still runs once, including side effects and exceptions. |
| `where T : struct` | `value == null` | Rejected with `CSXX2007`. |
| `where T : ITag` with an interface | `value != null` | Allowed. Comparing two `T` operands requires a reference constraint such as `where T : class, ITag`. |
| `where T : class where U : class` | `left == right` with `T` and `U` | Reference identity, even when the two arguments specialize to unrelated reference types. Two null references compare equal. |
| `where T : Parent where U : Child` | `left != right` | Allowed when one class inherits the other. Unrelated class bounds produce `CSXX2007`. |
| `where T : U where U : Parent` | `left == right` | The named base class also constrains `T`. Replacing `Parent` with the `class` keyword alone leaves `T` without a sufficient reference constraint. |

These rules cover the preview's built-in equality operators. Nullable value types, custom operator declarations and boxing are outside the subset. The contextual pass identifies open operands before specialization. For an overloaded expression whose result type is unavailable at that stage, store the result in an explicitly typed local first.

## Variance

Declare `interface ISource<out T> { T Read(); }` to convert an `ISource<Child>` to `ISource<Parent>`. Declare `interface ISink<in T> { void Push(T value); }` to convert an `ISink<Parent>` to `ISink<Child>`. The compiler checks the direction of each use, including nested generic arguments. A type used in both input and output positions must be invariant.

The standard library declares both `IEnumerable<out T>` and `IEnumerator<out T>` with covariant elements. A sequence of a derived type can flow to a base-typed consumer, including through a generic method.

The same rules apply to user-defined delegates. `Func` takes contravariant inputs and a covariant result. `Action`, `Predicate` and `Comparison` take contravariant inputs. Only reference arguments vary. For example, widening an integer to a long does not convert an `ISource<int>` to an `ISource<long>`.

## Diagnostics and limits

| Example | Result |
| --- | --- |
| `Example.Select(null, null)` | CSXX2014. No argument determines the type. Use `Example.Select<string>(null, null)`. |
| `Example.Select(true, 42)` | CSXX2014. Neither argument type accepts the other. |
| `Example.Last<int>(new string[1])` | CSXX2003. The explicit choice requires an integer array. |
| `F<T>(T x)` and `F<U>(U x)` | CSXX2002. Renaming a type parameter leaves the signature unchanged. |
| `T Twice<T>(T x) => x + x` | CSXX2007. An unconstrained type parameter cannot assume arithmetic support. |
| `Make<int>()` with `where T : class` | CSXX2014. The argument must be a reference type. |
| `interface I<out T> { void Put(T x); }` | CSXX2014. A covariant parameter appears in an input position. |
| `Example.Last([])` | CSXX2014. An empty collection supplies no element bounds. |
| `Read(x => x)` with `Func<int, int>` and `Func<string, string>` overloads | CSXX2008. Both bodies match exactly. |
| `Count([])` with `int[]` and `byte[]` overloads | CSXX2008. Neither array element type is preferred. |
| `All([1, 2])` with `T[]` and `List<T>` overloads | CSXX2008. Use `new[] { 1, 2 }` or `new List<int> { 1, 2 }`. |
| Passing `int[]` to `IEnumerable<long>` | CSXX2003. Sequence covariance requires reference element types. |

Array covariance, interface inheritance, generic methods on variant interfaces and multiple competing variant implementations on one receiver remain outside this subset. Value types (`struct`, `readonly struct`, and `record struct`) implement interfaces without boxing (`where T : struct, IInterface`, including C# 11 `static abstract` and `static virtual` interface members). The compiler rejects unsupported constraints such as `notnull`, `class?` and special framework bounds such as `System.Enum` or `System.Delegate`. A type parameter constructor call must use empty parentheses without an object initializer.

Contextual lambda conversion runs before the ordinary binder. A lambda with no input bound, such as `x => x + 1` passed to a sole `Func<T, U>` parameter, needs an explicit type for `x`. To bound compile time, the contextual pass divides a limited budget among competing targets when inspecting nested lambda bodies. Deep overload chains, complex method groups, or calls whose source types are unavailable before specialization can still need explicit types. Spread elements and target-free collection literals remain unsupported. This subset does not claim complete C# overload resolution.

When `List<byte>` and `List<long>` compete, a collection of `int` values
can use the byte overload only if each is a constant in the range 0 to
255. For example, `[256 - 1]` selects the byte overload. Both `[300]` and
`[n]` where `n` is an `int` variable select the long overload.

CSXX2025 rejects implicit numeric widening in the [parameters](../tests/compatibility/reject/method_group_widen.csxx)
or [result](../tests/compatibility/reject/method_result_widen.csxx) of a
resolved method group. Use an explicit lambda to request the conversion.
For example, `Func<int, string> f = n => Format(n);` accepts a method
declared as `string Format(long n)`.

## Native implementation

The binder checks argument expressions and uses their types to request concrete specializations. New specializations are batched across independent method bodies. The checker rebinds calls once their signatures are available. Each native call evaluates its receiver and arguments once. The final typed program contains ordinary functions, type layouts and GC maps for LLVM. A specialization of a generic virtual or interface slot requests the same arguments for linked implementations. Variant interface conversions reuse the original implementation through a typed dispatcher. Validation checks unused templates against placeholder types exposing the declared constraints. Those placeholders never enter native code.

The compiler bounds specialization depth, type spelling size and instance count. Recursive calls with the same type arguments share one specialization. Expanding recursion such as `F<T>() => F<T[]>()` produces CSXX2014.

Run `cargo test --locked --test inference --test generics --test generic_structs --test overloads` in a compiler checkout. The inference tests run native programs in debug and release modes under GC stress. The C# compatibility suite includes [collection arguments](../tests/compatibility/match/collection_inference.csxx), [overloaded lambda inputs and shared results](../tests/compatibility/match/overload_inference.csxx), [generic contracts](../tests/compatibility/match/generic_contracts.csxx), [recursive and dependent bounds](../tests/compatibility/match/generic_bounds.csxx) and [a rejected type argument](../tests/compatibility/reject/generic_constraint.csxx).

The 0.19 fixtures compare [inherited methods and nested calls](../tests/compatibility/match/inherited_overloads.csxx) and [competing sequence targets](../tests/compatibility/match/sequence_targets.csxx) with Roslyn. They also check that both compilers reject [ambiguous collection shapes](../tests/compatibility/reject/ambiguous_shape.csxx), [ambiguous inherited methods](../tests/compatibility/reject/inherited_ambiguity.csxx) and [value-type sequence widening](../tests/compatibility/reject/sequence_values.csxx).
