# Generic methods and type inference

CSharpX infers method type arguments from call arguments. Static and non-virtual instance methods can declare type parameters, including methods inside generic classes. Type names such as `Box<int>` still require explicit arguments.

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

* A value parameter of type `T` contributes the type of its argument. The compiler looks for a type in this set that accepts all the other bounds by implicit conversion. A derived class and its base can infer that base. Two sibling classes alone do not introduce their parent as a candidate.
* An array, rectangular array, task or constructed parameter supplies its component types recursively. CSharpX uses exact bounds inside these shapes. For `Read<T>(ISource<T> source)`, a class that implements `ISource<int>` contributes `int`. A class implementing multiple different constructions of that interface supplies no unique bound through it.
* A vector or `List<T>` argument supplies an element bound for an `IEnumerable<T>` parameter when every remaining candidate expects a sequence at that position. This can determine the input type of a second argument such as `Func<T, int>`. Overloads that mix a collection type and a sequence may require explicit arguments.
* `ref` and typed `out` arguments require the exact storage type. A bare `default`, `null` or `out var` supplies no bound. A second argument can still determine the type. An assignment target or return type alone cannot.
* Each overload is considered separately. An ordinary method wins over a generic method with identical applicable parameter types. Among generic overloads with the same substituted parameter types, a more specific parameter such as `T[]` can win over `T`. A call with explicit type arguments only considers generic methods of the requested arity.
* A typed delegate parameter can supply its input and result types. The compiler uses already known arguments and explicitly typed lambda parameters to establish inputs, then infers outputs from lambda bodies and method groups. In `Map(5, x => x + 1)` with parameters `T input, Func<T, U> transform`, both `T` and `U` become `int`. The output of one lambda can supply the input of another in the same call.
* Type arguments can include numeric scalars, Boolean values, strings, enums, structs, classes, interfaces, arrays, matrices and tasks. Other checks still apply to each concrete use. For example, a mutable object cannot become a cross-worker argument just because an async method accepts `T`.

## Diagnostics and limits

| Example | Result |
| --- | --- |
| `Example.Select(null, null)` | CSXX2014. No argument determines the type. Use `Example.Select<string>(null, null)`. |
| `Example.Select(true, 42)` | CSXX2014. Neither argument type accepts the other. |
| `Example.Last<int>(new string[1])` | CSXX2003. The explicit choice requires an integer array. |
| `F<T>(T x)` and `F<U>(U x)` | CSXX2002. Renaming a type parameter leaves the signature unchanged. |
| `T Twice<T>(T x) => x + x` | CSXX2007. An unconstrained type parameter cannot assume arithmetic support. |

Generic virtual methods, generic methods on interfaces, constraints, generic variance and array covariance remain outside this preview. Contextual lambda conversion runs before the ordinary binder. Overloads with multiple plausible delegate targets can require explicit parameter or delegate types. A lambda with no input bound, such as `x => x + 1` passed to a sole `Func<T, U>` parameter, needs an explicit type for `x`. This subset does not claim complete C# overload resolution.

## Native implementation

The binder checks argument expressions and uses their types to request concrete specializations. New specializations are batched across independent method bodies. The checker rebinds calls once their signatures are available. Each native call evaluates its receiver and arguments once. The final typed program contains ordinary functions, type layouts and GC maps for LLVM. Validation also checks unused templates with opaque placeholder types. Those placeholders never enter native code.

The compiler bounds specialization depth, type spelling size and instance count. Recursive calls with the same type arguments share one specialization. Expanding recursion such as `F<T>() => F<T[]>()` produces CSXX2014.

Run `cargo test --locked --test inference --test generics --test generic_structs --test overloads` in a compiler checkout. The inference tests run native programs in debug and release modes under GC stress. The inference, generic receiver and contextual inference programs also serve as comparison inputs for the C# compatibility suite.
