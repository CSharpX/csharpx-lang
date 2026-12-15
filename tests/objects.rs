//! Source-level reference semantics and dynamic dispatch in both native profiles.
use std::{fs, process::Command};

fn run_both(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("App.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "App.csxx"])
            .args(profile)
            .output()
            .unwrap();
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(
            output.stdout,
            expected.as_bytes(),
            "{profile:?}: {output:?}"
        );
    }
}

#[test]
fn objects_alias_while_structs_copy_and_receivers_run_once() {
    run_both(
        r#"using System;
var item = Counter.Create(3);
var box = new Box<Counter>(item);
var values = new Box<int>(item.Get());
var entry = new Entry<Counter> { Value = box.Read(), Count = values.Read() };
var copy = entry;
copy.Count++;
copy.Value.Add(2);
Console.WriteLine(item.Get());
Console.WriteLine(entry.Count);
Console.WriteLine(copy.Count);
Console.WriteLine(box.Read() == item && item.Self() == box.Value);
int i = 0;
var items = new[] { item, null };
items[i++].Touched++;
items[0].Self().Payload.Id = 17;
Console.WriteLine(i);
Console.WriteLine(item.Touched);
Console.WriteLine(item.Payload.Id);
Console.WriteLine(items[1] == null);
Console.WriteLine(item.Start);
Console.WriteLine(item.Id);
Console.WriteLine(new Box<string>("first") { Value = "last" }.Read());

struct Entry<T> { public T Value; public int Count; }
struct Data { public int Id; }
class Counter {
    public readonly int Start;
    public int Id { get; }
    public int Touched { get; set; }
    public Data Payload;
    private int count;
    Counter(int count) { this.count = count; Start = count; this.Id = 11; }
    public static Counter Create(int start) => new Counter(start) { Touched = 9 };
    public int Get() => count;
    private void Change(int delta) => count += delta;
    public void Add(int delta) { Change(delta); }
    public Counter Self() => this;
}
class Box<T> {
    public T Value { get; set; }
    public Box(T value) => Value = value;
    public T Read() => Value;
}
"#,
        "5\n3\n4\nTrue\n1\n10\n17\nTrue\n3\n11\nlast\n",
    );
}

#[test]
fn methods_dispatch_on_concrete_identity_even_for_equal_layouts() {
    run_both(
        r#"using System;
using Contracts;
var a = new Add();
var b = new Multiply();
a.Set(4);
ITransform first = a;
IState other = b;
other.Set(3);
Console.WriteLine(first == a && b == other && a != new Add());
var step = new Step { Operation = b };
var operations = new ITransform[] { first, step.Operation, new Constant<int>(9), null };
int n = 2;
foreach (ITransform op in operations) {
    if (op != null) n = op.Apply(n);
    Console.WriteLine(n);
}
var holder = new Holder<ITransform>(b);
Console.WriteLine(holder.Value.Apply(4));
Console.WriteLine(Factory.Identity(a).Apply(5));
Console.WriteLine(Factory.Make().Apply(5));
Console.WriteLine(Factory.Zero().Read());
Console.WriteLine(Factory.One().Read());
first = b;
Console.WriteLine(first.Apply(5));
namespace Contracts {
    public interface IState { void Set(int value); }
    public interface ITransform { int Apply(int n); }
    public interface INumber { int Read(); }
}
struct Step { public ITransform Operation; }
class Holder<T> {
    public T Value { get; }
    public Holder(T value) => Value = value;
}
class Add : IState, Contracts.ITransform {
    int x;
    public void Set(int n) => x = n;
    public int Apply(int n) => n + x;
}
class Multiply : ITransform, IState {
    int x;
    public void Set(int n) => x = n;
    public int Apply(int n) => n * x;
}
class Constant<T> : ITransform {
    public T Data;
    public Constant(T value) => Data = value;
    public int Apply(int n) => 9;
}
class Zero : INumber { public int Read() => 0; }
class One : INumber { public int Read() => 1; }
static class Factory {
    public static ITransform Identity(ITransform value) => value;
    public static ITransform Make() => new Add();
    public static INumber Zero() => new Zero();
    public static INumber One() => new One();
}
"#,
        "True\n6\n18\n9\n9\n12\n9\n5\n0\n1\n15\n",
    );
}

fn reject(cases: &[(&str, &str)]) {
    let dir = tempfile::tempdir().unwrap();
    for &(source, code) in cases {
        fs::write(dir.path().join("Bad.csxx"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(code), "{source}: {stderr}");
    }
}

#[test]
fn construction_visibility_and_value_storage_are_checked_before_codegen() {
    reject(&[
        ("new C(); class C { private C() {} }", "CSXX2008"),
        ("new C(1); class C {}", "CSXX2017"),
        ("new C(); class C { public C(int x) {} }", "CSXX2008"),
        ("new C(1); struct C { public int X; }", "CSXX2017"),
        ("new C(); static class C {}", "CSXX2017"),
        (
            "return; static class C { public void Run() {} }",
            "CSXX2017",
        ),
        (
            "return; class C { public C(int x) {} private C(int y) {} }",
            "CSXX2002",
        ),
        ("return; class C { public int X; void X() {} }", "CSXX2002"),
        (
            "return; class C { public int X; public int X { get; } }",
            "CSXX2002",
        ),
        ("var x = new C().X; class C { int X; }", "CSXX2017"),
        (
            "new C().X = 3; class C { public int X { get; private set; } }",
            "CSXX2017",
        ),
        (
            "new C { X = 3 }; class C { public int X { get; } }",
            "CSXX2017",
        ),
        (
            "new C { X = 3, X = 2 }; class C { public int X; }",
            "CSXX2002",
        ),
        (
            "new C().X++; class C { public readonly int X; }",
            "CSXX2017",
        ),
        (
            "return; class C { public C(C other) { other.X = 1; } public int X { get; } }",
            "CSXX2017",
        ),
        (
            "return; class C { public int X { get; } void Reset() => this.X = 0; }",
            "CSXX2017",
        ),
        (
            "new C().P.X++; class C { public S P { get; set; } } struct S { public int X; }",
            "CSXX2017",
        ),
        ("return; class C { static C Make() => this; }", "CSXX2017"),
        (
            "new C().F(); class C { public static void F() {} }",
            "CSXX2017",
        ),
        ("C.F(); class C { public void F() {} }", "CSXX2017"),
        ("new C().F(); class C { private void F() {} }", "CSXX2008"),
        (
            "Box<int> b = new Box<string>(); class Box<T> { public T Value; }",
            "CSXX2003",
        ),
        (
            "return; class Box<T> { T Value; public int Get() => Value; }",
            "CSXX2003",
        ),
        (
            "return; class Box<T> { public Box<Box<T>> Next; }",
            "CSXX2014",
        ),
    ]);
}

#[test]
fn interface_contracts_are_nominal_and_require_exact_signatures() {
    reject(&[
        ("return; class A {} class C : A {}", "CSXX2018"),
        ("return; class C : Missing {}", "CSXX2018"),
        ("return; interface I {} class C : I, I {}", "CSXX2018"),
        ("return; interface I {} static class C : I {}", "CSXX1002"),
        ("new I(); interface I {}", "CSXX2017"),
        ("I x = new C(); interface I {} class C {}", "CSXX2003"),
        (
            "I x = null; C y = x; interface I {} class C : I {}",
            "CSXX2003",
        ),
        (
            "I x = new C(); x.Get(); interface I {} class C : I { public void Get() {} }",
            "CSXX2008",
        ),
        (
            "return; interface I { void M(); } class C : I {}",
            "CSXX2018",
        ),
        (
            "return; interface I { void M(); } class C : I { void M() {} }",
            "CSXX2018",
        ),
        (
            "return; interface I { void M(); } class C : I { internal void M() {} }",
            "CSXX2018",
        ),
        (
            "return; interface I { void M(); } class C : I { public static void M() {} }",
            "CSXX2018",
        ),
        (
            "return; interface I { int M(); } class C : I { public long M() => 1; }",
            "CSXX2018",
        ),
        (
            "return; interface I { void M(int n); } class C : I { public void M(long n) {} }",
            "CSXX2018",
        ),
        (
            "return; interface I { void M(); } class C<T> : I {}",
            "CSXX2018",
        ),
    ]);
}

#[test]
fn implicit_arrays_consider_interface_candidates_in_any_position() {
    run_both(
        r#"using System;
I item = new A();
var last = new[] { new A(), new B(), item };
var first = new[] { item, new A(), new B() };
var middle = new[] { null, new B(), item, new A() };
foreach (var value in last) Console.Write(value.Read());
Console.WriteLine();
foreach (var value in first) Console.Write(value.Read());
Console.WriteLine();
Console.WriteLine(middle[0] == null && middle[2] == item);
Console.WriteLine(middle[1].Read());
interface I { int Read(); }
class A : I { public int Read() => 1; }
class B : I { public int Read() => 2; }
"#,
        "121\n112\nTrue\n2\n",
    );
    reject(&[
        (
            "var xs = new[] { new A(), new B() }; interface I {} class A : I {} class B : I {}",
            "CSXX2003",
        ),
        (
            "I i = null; var xs = new[] { new A(), new B(), i }; interface I {} class A : I {} class B {}",
            "CSXX2003",
        ),
        (
            "I i = null; J j = null; var xs = new[] { i, new A(), j }; interface I {} interface J {} class A : I, J {}",
            "CSXX2003",
        ),
    ]);
}
