//! Method inference uses the same checked argument expressions as explicit calls.
use std::{fs, process::Command};

fn profiles(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    for release in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
        cmd.current_dir(dir.path())
            .env("CSXX_GC_STRESS", "1")
            .args(["run", "Program.csxx"]);
        if release {
            cmd.arg("--release");
        }
        let output = cmd.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
            expected
        );
    }
}

#[test]
fn inherited_overloads_method_groups_and_nested_lambda_probes() {
    profiles(
        include_str!("compatibility/match/inherited_overloads.csxx"),
        "9\n42\n5\n4\n7\n248\nitem\n37\n5\n10\nTrue\n5\n11\n1\n",
    );
}

#[test]
fn sequence_results_supply_bounds_before_dependent_selectors_and_overload_ranking() {
    profiles(
        include_str!("compatibility/match/sequence_outputs.csxx"),
        "42\n23\n1\n16\n0\n3\n41\n8\n4\n12\narray\nlist\nsequence\nnative\n",
    );
}

#[test]
fn collection_overloads_preserve_direct_targets_before_sequence_adaptation() {
    profiles(
        include_str!("compatibility/match/sequence_targets.csxx"),
        "5\n10\n4\n5\n16\n4\narray\n5\n5\n0\n3\n1\nbyte\nlong\nlong\nlong\nbyte\nconverted\n42\n",
    );
}

#[test]
fn collection_elements_supply_bounds_before_overload_selection() {
    profiles(
        include_str!("compatibility/match/collection_inference.csxx"),
        "1\n1\n5000000000\n2\n0\ngeneric\nbyte\n4\n5\n7\n3\n35\n5\n0\n4\n10\n2\n",
    );
}

#[test]
fn contextual_overloads_infer_from_independent_return_expressions() {
    profiles(
        include_str!("compatibility/match/overload_inference.csxx"),
        "5\n22\n4\n17\n20\n4\n4\n3\n5000000000\n3\n5000000000\nlong\n5\n8\n4\n5\ntwo\n42\n",
    );
}

#[test]
fn channel_reads_project_item_types_into_contextual_calls() {
    profiles(
        r#"using System;
using System.Threading.Channels;
using System.Threading.Tasks;
var queue = Channel.CreateBounded<string>(1);
await queue.Writer.WriteAsync("verified");
if (!queue.Reader.TryRead(out var actual)) return 1;
Console.WriteLine(C.Map(actual, x => x.Length));
await queue.Writer.WriteAsync("correct");
Console.WriteLine(C.Map(await queue.Reader.ReadAsync(), x => x.Length));
queue.Writer.Complete();
return 0;

static class C
{
    public static U Map<T, U>(T data, Func<T, U> reader) => reader(data);
}"#,
        "8\n7\n",
    );
}

#[test]
fn inferred_calls_and_explicit_overloads() {
    profiles(
        include_str!("compatibility/match/inference.csxx"),
        "41\n5000000000\ntext\n16\n7\n42\ninteger\nscalar\narray\n9\n",
    );
}

#[test]
fn instance_and_static_methods_on_closed_and_derived_receivers() {
    profiles(
        include_str!("compatibility/match/generic_receivers.csxx"),
        "first\nsecond\n3\n4\n5\n6\n8\n9\n",
    );
}

#[test]
fn contextual_delegate_inputs_outputs_method_groups_and_nested_captures() {
    profiles(
        include_str!("compatibility/match/contextual_inference.csxx"),
        "6\n6\n1\n5000000001\n6\nok!\n8\n8\n4\n7\nclosed\n9\n7\n",
    );
}

#[test]
fn constraints_variant_interfaces_and_generic_virtual_dispatch() {
    profiles(
        include_str!("compatibility/match/generic_contracts.csxx"),
        "42\n42\n41\n0\n7\n7\n41\n41\n41\n41\n6\nselected\n",
    );
}

#[test]
fn recursive_and_dependent_bounds_and_contextual_overloads() {
    profiles(
        include_str!("compatibility/match/generic_bounds.csxx"),
        "5\nword\n3\n8\n4\n12\nfallback\ngeneric\n12\n6\ntext\n2\n10\n8\nboxed\ninherited\n7\n",
    );
}

#[test]
fn inherited_bounds_use_the_correct_closed_receiver() {
    profiles(
        r#"
using System;
Console.WriteLine(new Derived<int>().Get(new A()));
Console.WriteLine(new Derived<string>().Get(new B()));
Console.WriteLine(Use.Forward(new A(), 0));
interface IValue<T> { T Read(); }
class A : IValue<int> { public int Read() => 3; }
class B : IValue<string> { public string Read() => "done"; }
class Base<T>
{
    public virtual T Get<U>(U value) where U : IValue<T> => value.Read();
}
class Derived<R> : Base<R>
{
    public override R Get<V>(V value) => value.Read();
}
static class Use
{
    public static U Forward<T, U>(T value, U other) where T : IValue<U> => value.Read();
}
"#,
        "3\ndone\n3\n",
    );
}

#[test]
fn variant_dispatch_preserves_overload_slots_and_nested_sequence_types() {
    profiles(
        r#"
using System;
using System.Linq;
using System.Collections.Generic;

var item = new Dog { Number = 3 };
INeed<Animal> sink = new Handler();
INeed<Dog> specific = sink;
Console.WriteLine(specific.Handle(item));
Console.WriteLine(specific.Handle(item, 4));
Console.WriteLine(Context.Read(sink, specific, item, x => x.Number));
var dogs = new Dog[] { item, new Dog { Number = 8 } };
IEnumerable<Dog> typed = dogs.Where(d => true);
IEnumerable<Animal> wide = typed;
Console.WriteLine(wide.Sum(x => x.Amount()));
ISelect view = new Last();
Console.WriteLine(view.Pick(typed, item).Amount());
Console.WriteLine(view.Pick(typed, new Animal()).Amount());
Console.WriteLine(view.Pick(item, typed).Amount());
var last = new Last();
Console.WriteLine(last.Pick<int>(1,2));
Console.WriteLine(last.Pick(1,2));
Console.WriteLine(last.Pick(typed, item).Number);

interface INeed<in T> { int Handle(T x); int Handle(T x, int n); }
static class Context
{
    public static int Read<T>(INeed<T> a, INeed<T> b, T item, Func<T, int> read) => read(item);
}
class Handler : INeed<Animal>
{
    public int Handle(Animal x) => x.Amount();
    public int Handle(Dog x) => 0;
    public int Handle(Animal x, int n) => x.Amount() + n;
}
class Animal { public virtual int Amount() => 0; }
class Dog : Animal
{
    public int Number;
    public override int Amount() => Number;
}
interface ISelect
{
    T Pick<T>(IEnumerable<T> values, T fallback) where T : Animal;
    U Pick<U>(U fallback, IEnumerable<U> values) where U : Animal;
}
class First : ISelect
{
    public virtual T Pick<T>(IEnumerable<T> values, T fallback) where T : Animal => fallback;
    public virtual T Pick<T>(T fallback, IEnumerable<T> values) where T : Animal => fallback;
    public virtual T Pick<T>(T left, T right) where T : struct => left;
    public int Pick(int left, int right) => left + right;
}
class Middle : First
{
    public override T Pick<T>(IEnumerable<T> values, T fallback) => values.Last();
    public override T Pick<T>(T left, T right) => right;
}
class Last : Middle
{
    public override U Pick<U>(IEnumerable<U> values, U fallback) => base.Pick(values, fallback);
    public override U Pick<U>(U fallback, IEnumerable<U> values) => values.First();
}
"#,
        "3\n7\n3\n11\n8\n8\n3\n2\n3\n8\n",
    );
}

#[test]
fn matrices_bounds_declarations_and_task_shapes() {
    profiles(
        r#"
using System;
using System.Threading.Tasks;
var matrix = new int[1, 2];
matrix[0,1] = 17;
var nested = new Box<Box<int[,]>> { Value = new Box<int[,]> { Value = matrix } };
Console.WriteLine(C.Second(nested));
Console.WriteLine(C.Choose(new Child(), new Parent()).Read());
Console.WriteLine(C.Choose(3, default));
Console.WriteLine(C.Choose("go", "ahead"));
C.Clear(out int i);
Console.WriteLine(i);
int calls = 0;
Console.WriteLine(C.Choose(C.Bump(ref calls), C.Bump(ref calls)));
Console.WriteLine(calls);
Console.WriteLine(Helper<int>.Get(1, "done"));
Console.WriteLine(C.Read(new Derived()));
Console.WriteLine(await C.Forward(C.Async("task")));
Console.WriteLine(C.Choose(Color.Red, Color.Blue));
enum Color { Red, Blue }
class Parent { public int Read() => 42; }
class Child : Parent {}
class Derived : Reader<int> {}
class Reader<T> { public T Item; }
struct Box<T> { public T Value; }
static class Helper<T> {
    public static U Get<U>(T unused, U value) => value;
}
static class C {
    public static T Second<T>(Box<Box<T[,]>> value) => value.Value.Value[0, 1];
    public static T Choose<T>(T x, T y) => y;
    public static T Read<T>(Reader<T> reader) => reader.Item;
    public static void Clear<T>(out T value) { value = default(T); }
    public static int Bump(ref int n) { n++; return n; }
    public static async Task<T> Async<T>(T value) { await Task.Delay(1); return value; }
    public static Task<T> Forward<T>(Task<T> task) => task;
}
"#,
        "17\n42\n0\nahead\n0\n2\n2\ndone\n0\ntask\nBlue\n",
    );
}

#[test]
fn inference_rejects_missing_bounds_unsafe_instantiations_and_invalid_declarations() {
    let dir = tempfile::tempdir().unwrap();
    for (code, source) in [
        (
            "CSXX2014",
            include_str!("compatibility/reject/sequence_output_conflict.csxx"),
        ),
        (
            "CSXX2014",
            include_str!("compatibility/reject/sequence_output_constraint.csxx"),
        ),
        (
            "CSXX2008",
            include_str!("compatibility/reject/ambiguous_shape.csxx"),
        ),
        (
            "CSXX2008",
            include_str!("compatibility/reject/inherited_ambiguity.csxx"),
        ),
        (
            "CSXX2025",
            include_str!("compatibility/reject/method_group_widen.csxx"),
        ),
        (
            "CSXX2025",
            include_str!("compatibility/reject/method_result_widen.csxx"),
        ),
        (
            "CSXX2003",
            include_str!("compatibility/reject/sequence_values.csxx"),
        ),
        (
            "CSXX2008",
            include_str!("compatibility/reject/ambiguous_lambda.csxx"),
        ),
        (
            "CSXX2014",
            include_str!("compatibility/reject/empty_bounds.csxx"),
        ),
        (
            "CSXX2014",
            "C.Take([1, true]); class C { public static void Take<T>(T[] data) {} }",
        ),
        (
            "CSXX2014",
            "C.Take([null, default]); class C { public static void Take<T>(T[] data) {} }",
        ),
        (
            "CSXX2014",
            "C.Take([1, 2]); class C { public static void Take<T>(T data) {} }",
        ),
        (
            "CSXX2014",
            "C.Take(new int[1], 2L); class C { public static void Take<T>(T[] data, T other) {} }",
        ),
        (
            "CSXX2003",
            "using System; C.Bump(1, n => 5L); class C { public static T Bump<T>(T n, Func<T,T> f) => f(n); }",
        ),
        (
            "CSXX2014",
            "G<Loop> g = null; interface I {} class G<T> where T : I {} class Loop : Loop, Loop {}",
        ),
        (
            "CSXX2014",
            "return; class C<T> where T : new() { T Make<T>() => new T(); }",
        ),
        (
            "CSXX2014",
            "C.F(1); class C { public static T F<T>(T v) where T : class => v; }",
        ),
        (
            "CSXX2014",
            "C.F<string>(); class C { public static void F<T>() where T : struct {} }",
        ),
        ("CSXX2014", "return; class C { T Make<T>() => new T(); }"),
        (
            "CSXX2014",
            "C.Make<X>(); class X { private X() {} } class C { public static T Make<T>() where T : new() => new T(); }",
        ),
        (
            "CSXX2014",
            "C.Make<X>(); abstract class X {} class C { public static T Make<T>() where T : new() => new T(); }",
        ),
        (
            "CSXX2014",
            "return; class C { void F<T>(T x) { G(x); } void G<U>(U x) where U : struct {} }",
        ),
        (
            "CSXX2014",
            "G<int> g = default; struct G<T> where T : class { public T Value; }",
        ),
        (
            "CSXX2014",
            "G<int> g = null; delegate void G<T>(T x) where T : class;",
        ),
        ("CSXX2014", "G<int> g = null; class G<T> where T : class {}"),
        (
            "CSXX2014",
            "G<string> g = null; interface I {} class G<T> where T : I {}",
        ),
        (
            "CSXX2014",
            "return; class X<T,U> where T : U where U : T {}",
        ),
        ("CSXX2014", "return; class X<T> where T : Missing {}"),
        ("CSXX2014", "return; class X<T> where U : class {}"),
        (
            "CSXX2014",
            "return; class X<T> where T : new(), I {} interface I {}",
        ),
        (
            "CSXX2014",
            "return; class C<T> where T : X<int> {} class X<U> where U : class {}",
        ),
        (
            "CSXX2014",
            "return; interface I<out T> { void Write(T x); }",
        ),
        ("CSXX2014", "return; delegate T F<in T>();"),
        (
            "CSXX2014",
            "return; interface I<out T> { Box<T> Get(); } class Box<T> {}",
        ),
        (
            "CSXX2014",
            "return; interface I { void F<T>(T x) where T : class; } class C : I { public void F<T>(T x) {} }",
        ),
        (
            "CSXX2003",
            "I<int> n = null; I<long> m = n; interface I<out T> { T Get(); }",
        ),
        (
            "CSXX2003",
            "I<B> n = null; I<D> m = n; interface I<out T> { T Get(); } class B {} class D : B {}",
        ),
        (
            "CSXX2003",
            "return; class C<T> where T : struct { public T Get() => null; }",
        ),
        (
            "CSXX2008",
            "return; interface I { int Read(); } class C<T> where T : I { public int F(T x) => x.Missing(); }",
        ),
        (
            "CSXX2025",
            "using System; C.Map(x => x + 1); class C { public static U Map<T,U>(Func<T,U> f) => f(default(T)); }",
        ),
        (
            "CSXX2025",
            "using System; C.Map(1, x => null); class C { public static U Map<T,U>(T x, Func<T,U> f) => f(x); }",
        ),
        (
            "CSXX2008",
            "return; class Parent { protected T Get<T>(T value) => value; } class Child : Parent { int Bad(Parent other) => other.Get(1); }",
        ),
        (
            "CSXX2014",
            "int n = C.Make(); class C { public static T Make<T>() => default(T); }",
        ),
        (
            "CSXX2014",
            "C.Id(null); class C { public static T Id<T>(T value) => value; }",
        ),
        (
            "CSXX2014",
            "C.Id(default); class C { public static T Id<T>(T value) => value; }",
        ),
        (
            "CSXX2014",
            "C.F(1, true); class C { public static void F<T>(T x, T y) {} }",
        ),
        (
            "CSXX2014",
            "int x = 1; C.F(ref x, 2L); class C { public static void F<T>(ref T x, T y) {} }",
        ),
        (
            "CSXX2014",
            "C.F(out var x); class C { public static void F<T>(out T x) { x = default(T); } }",
        ),
        (
            "CSXX2014",
            "C.F(new int[2,2]); class C { public static void F<T>(T[] x) {} }",
        ),
        (
            "CSXX2014",
            "C.F(new B()); interface I<T> {} class B : I<int>, I<string> {} class C { public static void F<T>(I<T> x) {} }",
        ),
        (
            "CSXX2014",
            "C.F(new Box<int>(), 2L); class Box<T> {} class C { public static void F<T>(Box<T> x, T y) {} }",
        ),
        (
            "CSXX2002",
            "class C { void M<T>(ref T x) {} void M<U>(out U x) { x = default(U); } }",
        ),
        (
            "CSXX2002",
            "class C { void M<T>(T[] x) {} void M<U>(U[] x) {} }",
        ),
        (
            "CSXX2007",
            "return; class Box<T> { public U Bad<U>(U x) => x + x; }",
        ),
        ("CSXX2017", "G<int> x = null; static class G<T> {}"),
        (
            "CSXX2017",
            "G<int>.Bad(1); class G<T> { public U Bad<U>(U x) => x; }",
        ),
        (
            "CSXX2020",
            "return; class C { public override T M<T>(T x) => x; }",
        ),
        (
            "CSXX2018",
            "return; interface I { T M<T>(T x); } class C : I {}",
        ),
        (
            "CSXX2024",
            "using System.Threading.Tasks; C.Echo(new C()); class C { public static async Task<T> Echo<T>(T x) => x; }",
        ),
        (
            "CSXX2024",
            "using System.Threading.Tasks; C.Echo(new int[1]); class C { public static async Task<T> Echo<T>(T x) => x; }",
        ),
    ] {
        let source = source.replace('\n', " ");
        fs::write(dir.path().join("Invalid.csxx"), &source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Invalid.csxx"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        let msg = String::from_utf8_lossy(&output.stderr);
        assert!(
            msg.contains(code) && msg.contains("Invalid.csxx:1:"),
            "{source}: {output:?}"
        );
    }
}
