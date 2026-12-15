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
* A vector or `List<T>` argument supplies an element bound for an `IEnumerable<T>` parameter when every remaining candidate expects a sequence at that position. This can determine the input type of a second argument such as `Func<T, int>`. Overloads that mix a collection type and a sequence may require explicit arguments.
* `ref` and typed `out` arguments require the exact storage type. A bare `default`, `null` or `out var` supplies no bound. A second argument can still determine the type. An assignment target or return type alone cannot.
* Each overload is considered separately. An ordinary method wins over a generic method with identical applicable parameter types. Among generic overloads with the same substituted parameter types, a more specific parameter such as `T[]` can win over `T`. A call with explicit type arguments only considers generic methods of the requested arity.
* A typed delegate parameter can supply its input and result types. The compiler uses already known arguments and explicitly typed lambda parameters to establish inputs, then infers outputs from lambda bodies and method groups. In `Map(5, x => x + 1)` with parameters `T input, Func<T, U> transform`, both `T` and `U` become `int`. The output of one lambda can supply the input of another in the same call. When several `Func` candidates have the same inputs and distinct results, the compiler can use the lambda or method group result to choose an overload.
* Type arguments can include numeric scalars, Boolean values, strings, enums, structs, classes, interfaces, arrays, matrices and tasks. Other checks still apply to each concrete use. For example, a mutable object cannot become a cross-worker argument just because an async method accepts `T`.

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

Array covariance, interface inheritance, interface implementations on structs, generic methods on variant interfaces and multiple competing variant implementations on one receiver remain outside this preview. The compiler rejects unsupported constraints such as `unmanaged`, `notnull`, `class?` and special framework bounds such as `System.Enum` or `System.Delegate`. A type parameter constructor call must use empty parentheses without an object initializer.

Contextual lambda conversion runs before the ordinary binder. Overloads with multiple plausible delegate targets can require explicit parameter or delegate types. A lambda with no input bound, such as `x => x + 1` passed to a sole `Func<T, U>` parameter, needs an explicit type for `x`. This subset does not claim complete C# overload resolution.

## Native implementation

The binder checks argument expressions and uses their types to request concrete specializations. New specializations are batched across independent method bodies. The checker rebinds calls once their signatures are available. Each native call evaluates its receiver and arguments once. The final typed program contains ordinary functions, type layouts and GC maps for LLVM. A specialization of a generic virtual or interface slot requests the same arguments for linked implementations. Variant interface conversions reuse the original implementation through a typed dispatcher. Validation checks unused templates against placeholder types exposing the declared constraints. Those placeholders never enter native code.

The compiler bounds specialization depth, type spelling size and instance count. Recursive calls with the same type arguments share one specialization. Expanding recursion such as `F<T>() => F<T[]>()` produces CSXX2014.

Run `cargo test --locked --test inference --test generics --test generic_structs --test overloads` in a compiler checkout. The inference tests run native programs in debug and release modes under GC stress. The C# compatibility suite includes [generic contracts](../tests/compatibility/match/generic_contracts.csxx), [recursive and dependent bounds](../tests/compatibility/match/generic_bounds.csxx) and [a rejected type argument](../tests/compatibility/reject/generic_constraint.csxx).
