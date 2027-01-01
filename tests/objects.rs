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
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("invalid debug info"),
            "{output:?}"
        );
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
fn underscore_lookup_distinguishes_assignment_and_iteration() {
    run_both(
        include_str!("compatibility/match/underscore_scopes.csxx"),
        "7\n3\n7\n7\n41\n42\n",
    );
    reject(&[
        (
            "int _ = 0; foreach ((_, var n) in new[] { new R(1, 2) }) {} record R(int A, int B);",
            "CSXX1003",
        ),
        (
            "(_, var b) = new R(1, 2); record R(int A, int B); class _ {}",
            "CSXX2005",
        ),
        (
            "new C().Run(); class C { void _() {} public void Run() { (_, var b) = new R(1, 2); } } record R(int A, int B);",
            "CSXX2005",
        ),
        (
            "if (true) var (_, b) = new R(1, 2); System.Console.WriteLine(b); record R(int A, int B);",
            "CSXX2005",
        ),
    ]);
}

#[test]
fn deconstruction_requires_a_flat_pattern_and_a_matching_void_method() {
    reject(&[
        (
            "var (x, (y, z)) = new R(1, 2); record R(int A, int B);",
            "CSXX1002",
        ),
        (
            "var (x, y) = new R(1, 2, 3); record R(int A, int B, int C);",
            "CSXX2008",
        ),
        (
            "var (x, y) = new R(); class R { public int Deconstruct(out int a, out int b) { a = 1; b = 2; return 3; } }",
            "CSXX2017",
        ),
        (
            "var rows = new[] { new R(1, 2) }; foreach (var (x, _) in rows) { System.Func<int> f = () => x++; } record R(int X, int Y);",
            "CSXX2010",
        ),
        (
            "{ var (x, y) = new R(1, 2); } System.Console.WriteLine(x); record R(int A, int B);",
            "CSXX2005",
        ),
    ]);
}

#[test]
fn required_members_cannot_be_bypassed_by_generic_construction_or_accessors() {
    reject(&[
        (
            "return; class C { public required int X { get; } }",
            "CSXX2017",
        ),
        (
            "return; class C { public required int X { get; protected set; } }",
            "CSXX2017",
        ),
        (
            "var x = new Child(); class Base { public required int A; } class Child : Base {}",
            "CSXX2017",
        ),
        (
            "var x = new Maker<Child>(); class Base { public required int A; } class Child : Base {} class Maker<T> where T : new() {}",
            "CSXX2014",
        ),
        (
            "Box x = new(); class Box { public required string Text { get; init; } }",
            "CSXX2017",
        ),
    ]);
}

#[test]
fn with_rejects_private_storage_and_incompatible_fields() {
    reject(&[
        (
            "using System; Span<byte> s = stackalloc byte[2]; var t = s with { Count = 12 };",
            "CSXX2017",
        ),
        (
            "using System; Memory<byte> m = new byte[2]; var n = m with { Start = -1 };",
            "CSXX2017",
        ),
        (
            "var a = new Data(); var b = a with { N = true }; struct Data { public int N; }",
            "CSXX2003",
        ),
        (
            "var a = new Data(); var b = a with { M = 2 }; struct Data { public int N; }",
            "CSXX2010",
        ),
    ]);
}

#[test]
fn positional_records_reject_unsupported_forms_and_conflicts() {
    reject(&[
        (
            "var x = new C(); var y = x with { }; class C {}",
            "CSXX2017",
        ),
        (
            "var r = new R(1); var s = r with { X = false }; record R(int X);",
            "CSXX2003",
        ),
        (
            "var r = new R(1) { X = 1, X = 2 }; record R(int X);",
            "CSXX2002",
        ),
        (
            "return; class C { public int X { get; init; } public C(C other) { other.X = 1; } }",
            "CSXX2017",
        ),
        (
            "return; class C { public int X { get; init; } public void Set() { X = 1; } }",
            "CSXX2017",
        ),
        (
            "var r = new R(1); Change.F(ref r.X); record R(int X); static class Change { public static void F(ref int x) {} }",
            "CSXX2017",
        ),
        ("return; record R(int[,] Data);", "CSXX1002"),
        ("return; record R(ref int X);", "CSXX1002"),
        ("return; record R(int X) : B; record B();", "CSXX1002"),
        ("return; record R(int X); class Derived : R {}", "CSXX2020"),
        ("return; record R(int X, int X);", "CSXX2002"),
        ("return; record R(int X, int get_X);", "CSXX2002"),
        ("return; record R(int set_X, int X);", "CSXX2002"),
        ("return; record get_X(int X);", "CSXX2002"),
        ("return; record Deconstruct(int X);", "CSXX2002"),
        ("return; record R(int op_Equality);", "CSXX2002"),
        ("return; record R(int GetType);", "CSXX2002"),
        ("return; record R(int Clone);", "CSXX2002"),
        ("return; record file(int V);", "CSXX1002"),
    ]);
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
fn interface_indexers_dispatch_inherited_accessors_once() {
    run_both(
        include_str!("compatibility/match/interface_index.csxx"),
        "1\n23\n23\n30\n30\n2\n7\n44\n",
    );
    reject(&[
        (
            "I a = null; a[1] = 5; interface I { int this[int i] { get; } }",
            "CSXX2017",
        ),
        (
            "return; interface I { int this[int x] { get; set; } } class C : I { public int this[int x] => x; }",
            "CSXX2018",
        ),
        (
            "I a = null; int n = a.Count; interface A { int Count { get; } } interface B { int Count { get; } } interface I : A, B {}",
            "CSXX2008",
        ),
    ]);
}

#[test]
fn interface_contracts_are_nominal_and_require_exact_signatures() {
    reject(&[
        ("return; sealed class A {} class C : A {}", "CSXX2020"),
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

#[test]
fn inherited_layouts_virtual_slots_and_base_calls_share_the_receiver() {
    run_both(
        r#"using System;
var leaf = new Leaf();
Root root = leaf;
IScore score = leaf;
Console.WriteLine(root == leaf && score == root);
Console.WriteLine(score.Score());
Console.WriteLine(root.Describe());
Console.WriteLine(Leaf.Offset());
var items = new[] { leaf, new Other(), root };
foreach (var item in items) Console.WriteLine(item.Score());

interface IScore { int Score(); }
abstract class Root : IScore {
    private int seed;
    public int Count { get; protected set; }
    protected Root(int n) { seed = n; Count = 1; }
    public static int Offset() => 5;
    protected int Value() => seed + Count;
    public abstract int Score();
    public virtual string Describe() => "score " + Score();
}
class Mid : Root {
    protected int factor;
    public Mid() : base(Offset()) { factor = 3; base.Count++; }
    public sealed override int Score() => factor * Value();
    public override string Describe() => base.Describe() + " mid";
}
sealed class Leaf : Mid {
    public override string Describe() => base.Describe() + " leaf";
}
class Other : Root {
    public Other() : base(8) {}
    public override int Score() => Value();
}"#,
        "True\n21\nscore 21 mid leaf\n5\n21\n9\n21\n",
    );
}

#[test]
fn generic_bases_forward_reference_arguments_through_abstract_methods() {
    run_both(
        r#"using System;
Cell<string> cell = new Storage<string>("first");
var next = "second";
cell.Exchange(ref next, out var stored);
Console.WriteLine(next + ":" + stored + ":" + cell.Read());
abstract class Cell<T> {
    protected T value;
    protected Cell(T first) { value = first; }
    public abstract void Exchange(ref T next, out T result);
    public T Read() => value;
}
class Storage<T> : Cell<T> {
    public Storage(T first) : base(first) {}
    public override void Exchange(ref T next, out T result) {
        Ops.Swap<T>(ref next, ref value);
        result = value;
    }
}
static class Ops {
    public static void Swap<T>(ref T a, ref T b) {
        T tmp = a; a = b; b = tmp;
    }
}"#,
        "first:second:second\n",
    );
}

#[test]
fn invalid_hierarchies_and_inherited_access_are_diagnostics() {
    reject(&[
        ("return; class C : D {} class D : C {}", "CSXX2020"),
        (
            "return; class C : A, B {} class A {} class B {}",
            "CSXX2020",
        ),
        (
            "return; class C : I, B {} interface I {} class B {}",
            "CSXX2020",
        ),
        (
            "return; class C : B {} class B { private B() {} }",
            "CSXX2008",
        ),
        (
            "return; class C : B {} class B { public B(int n) {} }",
            "CSXX2008",
        ),
        ("new A(); abstract class A {}", "CSXX2017"),
        (
            "return; abstract class A { public abstract void F(); } class C : A {}",
            "CSXX2020",
        ),
        (
            "return; class A { public void F() {} } class C : A { public override void F() {} }",
            "CSXX2020",
        ),
        (
            "return; class A { public virtual int F() => 1; } class C : A { public override long F() => 2; }",
            "CSXX2020",
        ),
        (
            "return; class A { public virtual void F() {} } class B : A { public sealed override void F() {} } class C : B { public override void F() {} }",
            "CSXX2020",
        ),
        (
            "return; abstract class A { public abstract void F(); } class C : A { public override void F() { base.F(); } }",
            "CSXX2020",
        ),
        (
            "new C().X = 1; class A { public int X { get; protected set; } } class C : A {}",
            "CSXX2017",
        ),
        (
            "return; class A { private int n; } class C : A { public int Get() => n; }",
            "CSXX2017",
        ),
        (
            "return; class A { protected int n; } class C : A { public int Get(A other) => other.n; }",
            "CSXX2017",
        ),
        (
            "return; class A { public readonly int n; } class C : A { public C() { n = 1; } }",
            "CSXX2017",
        ),
        (
            "return; class A { private void F() {} } class C : A { public void G() { base.F(); } }",
            "CSXX2008",
        ),
    ]);
}

#[test]
fn ref_aliases_preserve_evaluation_order_and_dictionary_misses_clear_out_storage() {
    run_both(
        r#"using System;
using System.Collections.Generic;
var data = new[] { 10, 0 };
int index = 0;
Ops.Move(ref data[index++], out data[index++]);
Console.WriteLine(index + ":" + data[0] + ":" + data[1]);
Ops.Move(ref data[0], out data[0]);
Console.WriteLine(data[0]);
var map = new Dictionary<string, string> { ["id"] = "found" };
string value;
Console.WriteLine(map.TryGetValue("id", out value));
Console.WriteLine(value);
Console.WriteLine(map.TryGetValue("absent", out value));
Console.WriteLine(value == null);
var empty = new Dictionary<int, int>();
Console.WriteLine(empty.TryGetValue(0, out int missing));
Console.WriteLine(missing);
static class Ops {
    public static void Move(ref int a, out int b) { a++; b = a + 5; a++; }
}"#,
        "2:12:16\n19\nTrue\nfound\nFalse\nTrue\nFalse\n0\n",
    );
}

#[test]
fn by_reference_parameters_require_matching_modifiers_and_mutable_storage() {
    reject(&[
        (
            "return; class A { void F(ref int n) {} void F(out int n) { n = 1; } }",
            "CSXX2002",
        ),
        (
            "int n = 2; A.F(n); class A { public static void F(ref int n) {} }",
            "CSXX2003",
        ),
        (
            "int n = 2; A.F(out n); class A { public static void F(ref int n) {} }",
            "CSXX2003",
        ),
        (
            "int n = 2; A.F(ref n); class A { public static void F(ref long n) {} }",
            "CSXX2003",
        ),
        (
            "A.F(out long n); class A { public static void F(out int n) { n = 1; } }",
            "CSXX2021",
        ),
        (
            "A.F(ref new A().P); class A { public int P { get; set; } public static void F(ref int n) {} }",
            "CSXX2021",
        ),
        (
            "A.F(ref new A().P); class A { public readonly int P; public static void F(ref int n) {} }",
            "CSXX2017",
        ),
        (
            "using System.Collections.Generic; var a = new List<int>(); A.F(out a[0]); class A { public static void F(out int n) { n = 1; } }",
            "CSXX2021",
        ),
    ]);
}

#[test]
fn cleanup_can_replace_a_pending_exception_before_the_outer_catch() {
    run_both(
        r#"using System;
try {
    try { throw new Failure("original"); }
    finally { throw new Specific("replacement"); }
}
catch (Other) { Console.WriteLine("wrong"); }
catch (Failure e) { Console.WriteLine(e.Message); }
catch { Console.WriteLine("wrong"); }
finally { Console.WriteLine("done"); }
class Failure : Exception { public Failure(string s) : base(s) {} }
class Specific : Failure { public Specific(string s) : base(s) {} }
class Other : Exception {}"#,
        "replacement\ndone\n",
    );
}

#[test]
fn unhandled_exceptions_exit_after_cleanup_with_the_original_message() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Throw.csxx"),
        r#"using System;
try { throw new Exception("unhandled"); }
finally { Console.WriteLine("clean"); }"#,
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Throw.csxx"])
            .args(profile)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stdout, b"clean\n");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Unhandled exception: unhandled"),
            "{output:?}"
        );
    }
}

#[test]
fn reject_invalid_catches_rethrows_and_control_transfers() {
    reject(&[
        ("throw 1;", "CSXX2003"),
        ("throw;", "CSXX2022"),
        ("try {} catch (A e) {} class A {}", "CSXX2022"),
        (
            "using System; try {} catch (Exception) {} catch (Failure) {} class Failure : Exception {}",
            "CSXX2022",
        ),
        ("try {} catch {} catch (System.Exception) {}", "CSXX1003"),
        ("try {} finally { return; }", "CSXX2022"),
        ("while (true) { try {} finally { break; } }", "CSXX2022"),
        ("try {} catch { try {} finally { throw; } }", "CSXX2022"),
    ]);
}

#[test]
fn overload_selection_precedes_virtual_dispatch() {
    run_both(
        r#"using System;
var leaf = new Leaf();
Parent<int> parent = leaf;
Console.WriteLine(leaf.F(1));
Console.WriteLine(parent.F(1));
Console.WriteLine(leaf.CallBase());
Console.WriteLine(leaf.Read());
class Parent<T> {
    public virtual int F(T n) => 1;
    protected static int Number() => 4;
}
class Middle : Parent<int> { public override int F(int n) => 3; }
sealed class Leaf : Middle {
    public int F(long n) => 2;
    public int CallBase() => base.F(1);
    public int Read() => Middle.Number();
}"#,
        "2\n3\n3\n4\n",
    );
    reject(&[
        (
            "return; sealed class C { public virtual int F() => 1; }",
            "CSXX2020",
        ),
        (
            "return; interface I { int F(); } abstract class A : I {}",
            "CSXX2018",
        ),
    ]);
}

#[test]
fn only_accessible_ancestral_members_shadow_type_names() {
    run_both(
        r#"using System;
Console.WriteLine(new Child<string>().Read(new Child<int>()));
class Parent {
    private int Utility;
    protected int Value() => 20;
}
class Child<T> : Parent {
    public int Read(Child<int> peer) => Utility.Get() + peer.Value();
}
static class Utility { public static int Get() => 22; }"#,
        "42\n",
    );
    reject(&[(
        "return; class A { public int Util() => 0; } class B : A { public int Read() => Util.Get(); } class Util { public static int Get() => 42; }",
        "CSXX2008",
    )]);
}

#[test]
fn virtual_getters_and_setters_respect_base_and_evaluation_order() {
    run_both(
        include_str!("compatibility/match/virtual_accessors.csxx"),
        "5\n50\n50\n50\n53\n50\n8\n8\n90\n90\n1831\n36638\n8\n1212\n170\n170\n8\n12\n13\n4\n",
    );
}

#[test]
fn property_dispatch_respects_access_and_override_contracts() {
    reject(&[
        ("class A { public static virtual int X => 1; }", "CSXX1003"),
        ("sealed class A { public virtual int X => 1; }", "CSXX2020"),
        ("struct A { public virtual int X => 1; }", "CSXX1003"),
        ("class A { public override int X => 3; }", "CSXX2020"),
        (
            "abstract class A { public abstract int X { get => 1; } }",
            "CSXX1003",
        ),
        (
            "abstract class A { public abstract int X { get; } } class B : A {}",
            "CSXX2020",
        ),
        (
            "abstract class A { public abstract int X { get; } } class B : A { public override int X => base.X; }",
            "CSXX2020",
        ),
        (
            "class A { public virtual int X => 1; } class B : A { public sealed override int X => 2; } class C : B { public override int X => 3; }",
            "CSXX2020",
        ),
        (
            "class A { public virtual int X => 1; } class B : A { public override long X => 2L; }",
            "CSXX2020",
        ),
        (
            "var a = new A(); a.X++; class A { public virtual int X { get => 1; protected set {} } }",
            "CSXX2017",
        ),
        (
            "var a = new A(); a.X++; class A { public virtual int X => 1; }",
            "CSXX2010",
        ),
    ]);
}

#[test]
fn generic_extensions_preserve_receiver_identity_and_lexical_order() {
    run_both(
        include_str!("compatibility/match/extension.csxx"),
        "True\n7\n10\n121\n1\n3\n9\n0\n4\n5\n6\n4\n8\n10\nTrue\n",
    );
}

#[test]
fn extension_declarations_candidates_and_ambiguity_are_checked() {
    reject(&[
        (
            "class Bad { public static int Len(this string x) => 1; }",
            "CSXX1003",
        ),
        (
            "static class Bad<T> { public static int Len(this T x) => 1; }",
            "CSXX1003",
        ),
        (
            "static class Outer { public static class Bad { public static int Len(this int x) => 1; } }",
            "CSXX1003",
        ),
        (
            "static class Bad { public int Len(this string x) => 1; }",
            "CSXX1003",
        ),
        (
            "static class Bad { public static int Len(int i, this string x) => i; }",
            "CSXX1003",
        ),
        (
            "static class Bad { public static int Len(this int i = 0) => i; }",
            "CSXX1003",
        ),
        (
            "int i = 1; int j = i.Widen(); static class E { public static int Widen(this long value) => 7; }",
            "CSXX2003",
        ),
        (
            "int i = 1; int j = i.V(); namespace Hidden { public static class E { public static int V(this int n) => n; } }",
            "CSXX2008",
        ),
        (
            "int i = 1; int j = i.V(); static class E { private static int V(this int n) => n; }",
            "CSXX2008",
        ),
        (
            "using static E; int j = V(4); static class E { public static int V(this int n) => n; }",
            "CSXX2008",
        ),
        (
            "int i = 1; int j = i.V(); static class E { public static int V<T>(this T n) where T : C => 8; } class C {}",
            "CSXX2014",
        ),
        (
            "using A; using B; int j = (2).V(); namespace A { public static class E { public static int V(this int n) => n; } } namespace B { public static class E { public static int V(this int n) => n; } }",
            "ambiguous call",
        ),
        (
            "int j = new X().V(null); class X { public int V(string s) => 1; public int V(int[] s) => 2; } static class E { public static int V(this X x, string s) => 3; }",
            "ambiguous call",
        ),
    ]);
}

#[test]
fn operator_lookup_stops_at_the_first_applicable_base_per_operand() {
    run_both(
        include_str!("compatibility/match/inherited_operators.csxx"),
        "10\n50\n63\n33\n65\n42\n70\n10\n10\n2\n",
    );
}

#[test]
fn generic_reference_patterns_keep_provenance_after_specialization() {
    run_both(
        include_str!("compatibility/match/open_reference_patterns.csxx"),
        "5\nTrue\n5\nTrue\nTrue\n-1\n7\nFalse\nTrue\nTrue\n-1\n2\n6\n",
    );
    reject(&[(
        "var x = new C<int>().No(new A()); class A {} class B {} class C<T> { public bool No(A a) => a is B unrelated; }",
        "CSXX2007",
    )]);
}

#[test]
fn generic_array_patterns_preserve_nullability_aliases_and_side_effects() {
    run_both(
        include_str!("compatibility/match/array_extension.csxx"),
        "4\n7\n-3\n4\n0\n0\n-1\n254\nTrue\n2\n3\n-1\nTrue\nFalse\n",
    );
}

#[test]
fn generic_array_patterns_do_not_relax_concrete_array_assignment() {
    reject(&[
        ("uint[] a = new uint[1]; int[] b = a;", "CSXX2003"),
        (
            "int[] a = new int[1]; if (a is float[] x) System.Console.WriteLine(x.Length);",
            "CSXX2007",
        ),
        (
            "E.Bad(3, new int[0]); static class E { public static bool Bad<T>(T x, int[] a) => a is float[]; }",
            "CSXX2007",
        ),
        (
            "E.Bad(new float[1]); static class E { public static int[] Bad<T>(T[] a) => a; }",
            "CSXX2003",
        ),
    ]);
}

#[test]
fn user_extensions_and_inapplicable_linq_names_resolve_once() {
    run_both(
        include_str!("compatibility/match/linq_extension.csxx"),
        "14\n42\n3\n1\n42\n2\n15\n5\n7\n15\n106\n4\n",
    );
}

#[test]
fn array_extension_named_first_does_not_require_linq() {
    run_both(
        include_str!("compatibility/match/linq_shadow.csxx"),
        "4\n4\n0\n6\n",
    );
}

#[test]
fn stackalloc_pointers_preserve_element_strides_and_generic_substitution() {
    run_both(
        include_str!("compatibility/match/stack_pointer.csxx"),
        "22\n8589934609\n8\n5148\n0.125\n2147483649\nTrue\n",
    );
}

#[test]
fn tuple_names_survive_constructor_free_collection_initializers() {
    run_both(
        include_str!("compatibility/match/tuple_initializers.csxx"),
        "first41\nlast42\nvalue\npair17\n6\n7\n",
    );
    reject(&[
        (
            "using System.Collections.Generic;var x=new List<(int a,int a)>{(1,2)};",
            "CSXX1003",
        ),
        (
            "using System.Collections.Generic;var x=new List<(int a,int b)>{(1,2)}; System.Console.WriteLine(x[0].c);",
            "CSXX2010",
        ),
        ("required = 1;", "CSXX2005"),
        (
            "var x = new Data();class Data {public required int Id { get; init; }}",
            "CSXX2017",
        ),
    ]);
}

#[test]
fn tuple_names_follow_static_type_and_storage_is_positional() {
    run_both(
        include_str!("compatibility/match/named_tuples.csxx"),
        "126\n0\n43\n42\n345\n6\n48\n6\n21\n24\n23\n7\n18\n9\n13\n7\n6\n",
    );
}

#[test]
fn tuple_names_do_not_escape_or_change_overload_identity() {
    reject(&[
        ("(long,long)? p=(1,2,3);", "CSXX2003"),
        ("(int,int)? p=(1L,2L);", "CSXX2003"),
        ("(int,int)? a=(1,2);(long,long) b=a;", "CSXX2003"),
        (
            "(long,long)? a=(1,2);System.Console.WriteLine(a==(1,2,3));",
            "CSXX2007",
        ),
        (
            "C.F((1,2));static class C {public static void F((long,int)? x) {}public static void F((int,long)? x) {}}",
            "CSXX2008",
        ),
        ("var t = (a:1, a:2);", "CSXX1003"),
        ("var t = (Item2:1, b:2);", "CSXX1003"),
        ("var t = (Rest:1, b:2);", "CSXX1003"),
        ("var t = (1, null);", "CSXX2007"),
        (
            "int t = 1; var pair = (t, t); System.Console.WriteLine(pair.t);",
            "CSXX2010",
        ),
        (
            "var t = (a:1, b:2); (int x, int y) v = t; System.Console.WriteLine(v.a);",
            "CSXX2010",
        ),
        (
            "class C { public static void F((int a,int b) p) {} public static void F((int x,int y) p) {} }",
            "CSXX2002",
        ),
        ("var t = (x:1,y:2); (int x,int y,int z) u = t;", "CSXX2003"),
        ("var t = (1,2); (int x,string s) u = t;", "CSXX2003"),
        (
            "var t = (1,2); System.Console.WriteLine(t == (1,2,3));",
            "CSXX2007",
        ),
    ]);
}

#[test]
fn tuple_conversions_comparisons_and_formatting() {
    run_both(
        include_str!("compatibility/match/tuple_edges.csxx"),
        "2\n3\n1\n2\na\n3\n4\n3\n(2, 3)\n(1, (2, three))\nTrue\nTrue\nFalse\nFalse\n4\nTrue\n8\n(4, 4)\n3\n5\n",
    );
}

#[test]
fn nested_public_structs_preserve_owners_and_member_bindings() {
    run_both(
        include_str!("compatibility/match/nested_structs.csxx"),
        "3\n5\n4294967299\n25\n127\n12\n5\n0\n15\nTile\n",
    );
}

#[test]
fn nested_structs_reject_inaccessible_duplicate_and_recursive_declarations() {
    reject(&[
        ("var a = new X.A(); class X { struct A {} }", "CSXX2017"),
        ("class X { public struct X {} }", "CSXX2002"),
        ("class X { public struct A {} public int A; }", "CSXX2002"),
        (
            "class X { public struct A {} public class A {} }",
            "CSXX2002",
        ),
        (
            "class X { public struct A { public B b; } public struct B { public A a; } }",
            "CSXX2010",
        ),
    ]);
}

#[test]
fn using_aliases_qualify_types_and_namespaces_in_lexical_order() {
    run_both(
        include_str!("compatibility/match/using_alias.csxx"),
        "8\n999\n999\nT\nTypes\nMake\nValue\n10\n4294967297\n9223372036854775807\n1\n4\nzero\n5\n16\n999\n9\n123\n31\n333\nclosed\n17\nPrint\n0\n88\n",
    );
}

#[test]
fn builtin_type_imports_respect_arity_and_internal_property_setters() {
    run_both(
        include_str!("compatibility/match/builtin_arity.csxx"),
        "12\n1\n13\n",
    );
}

#[test]
fn borrowed_extensions_alias_writable_storage_and_keep_source_order() {
    run_both(
        include_str!("compatibility/match/ref_extension.csxx"),
        "2\n5\n12\n1\n24\n24\n12\n9\n27\n27\n12\n10\n10\n1\n18\n18\n3\n6\n6\n0\n42\n5\n",
    );
}

#[test]
fn ref_extension_declarations_mutability_and_exact_receivers() {
    reject(&[(
        r#"System.Console.WriteLine(N.X.C.F());
           namespace N {
               public static class B { public static int M(this int x) => 1; }
               namespace X {
                   public static class A {public static int M(this ref int x) => 2;}
                   class C {public static int F() => (5).M();}
               }
           }"#,
        "CSXX2010",
    )]);
    let refs = "static class E { public static void Inc(this ref int x) { x++; } }";
    for (body, error) in [
        ("int i = 1; (i+1).Inc();", "CSXX2010"),
        (
            "int[] a = new int[1]; foreach (int x in a) x.Inc();",
            "CSXX2010",
        ),
        (
            "var b = new B(); b.X.Inc(); class B { public int X {get;set;} }",
            "CSXX2021",
        ),
        (
            "var b = new B(); b.X.Inc(); class B { public readonly int X; }",
            "CSXX2017",
        ),
        ("short y = 1; y.Inc();", "CSXX2003"),
        (
            "class B {public static void Y(in int x) { x.Inc(); }}",
            "CSXX2010",
        ),
        (
            "int i = 1; i.Inc(); static class V {public static void Inc(this int x){}}",
            "ambiguous call",
        ),
        ("int i = 1; E.Inc(i);", "CSXX2003"),
    ] {
        reject(&[(&format!("{body} {refs}"), error)]);
    }
    for declaration in [
        "M(this ref string x)",
        "M(this in int[] x)",
        "M(this ref S x)",
        "M(this out int x)",
        "M<T>(this ref T x)",
        "M<T>(this ref T x) where T:class",
        "M<T>(this in T x) where T:struct",
        "M(this ref int x = 42)",
        "M(int i, this ref int x)",
    ] {
        reject(&[(
            &format!("class S {{}} static class E {{ public static void {declaration} {{}} }}"),
            "CSXX1003",
        )]);
    }
}

#[test]
fn pointer_updates_preserve_evaluation_order_and_element_strides() {
    run_both(
        include_str!("compatibility/match/pointer_cursor.csxx"),
        "True\n8\n-8\n88\n88\n77\n44\n66\n77\n22\n33\n33\n66\n55\n33\n101\n707\nTrue\nTrue\nTrue\n1\n16\n123\n7\n8\n12\n11\n25\n44\n33\n4\n2\n",
    );
}

#[test]
fn nested_generic_owners_capture_outer_arguments_constraints_and_static_state() {
    run_both(
        include_str!("compatibility/match/generic_enclosing_types.csxx"),
        "21\n43\n1\n1\n42\n4\n2\n21\n17\n2.5\n33\ntag\n91\n17\nnested\n19\n4\n11\n7\n300\n4\n",
    );
}

#[test]
fn nested_generic_owners_check_arity_and_access_at_each_level() {
    reject(&[
        (
            "var x = new A<int, int>.B(); class A<T> { public class B<U> {} }",
            "CSXX2014",
        ),
        (
            "var x = new A<int>.B<int>(); class A<T,U> { public class B {} }",
            "CSXX2014",
        ),
        (
            "var x = new A<string>.B(); class A<T> where T:struct { public struct B { public T Item; } }",
            "T : struct",
        ),
        (
            "var x = new A<int>.B<string>(); class A<T> { public class B<U> where U:struct {} }",
            "U : struct",
        ),
        (
            "var x = new A<int>.B(); class A<T> { private T item; public class B { public T Get() => item; } }",
            "CSXX2017",
        ),
        (
            "var x = A<int>.item; class A<T> { private static T item; public class B { public T Get() => item; } }",
            "CSXX2017",
        ),
        (
            "var x = new A<int>.B(); class A { private static int V; } class A<T> { public class B { public int Get() => V; } }",
            "CSXX2005",
        ),
        (
            "var x = new A<int>.B(); class A<T> { public class B { public int Get() => A.F(); } } class A { private static int F()=>0; }",
            "CSXX2008",
        ),
    ]);
}

#[test]
fn nested_generic_owners_resolve_aliases_across_compilation_units() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Nested.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"/>"#,
    )
    .unwrap();
    fs::write(
        root.join("Definitions.csxx"),
        r#"
namespace Devices;
public partial class View<T> where T:struct {
    public class Entry {
        public T Value;
        public T Read() => Echo<T>(Value);
    }
}"#,
    )
    .unwrap();
    fs::write(
        root.join("Members.csxx"),
        r#"
namespace Devices;
public partial class View<T> where T:struct {
    private static U Echo<U>(U value) => value;
    public static Entry From(T x) => new Entry { Value=x };
}"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using Devices;
using Slot = global::Devices.View<int>.Entry;
Slot entry = View<int>.From(42);
System.Console.WriteLine(entry.Read());
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["run", "."])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");
}

#[test]
fn nullable_tuples_preserve_aliases_evaluation_and_numeric_lifts() {
    run_both(
        include_str!("compatibility/match/nullable_tuples.csxx"),
        "6\n12\n6\n4\n3\nTrue\nTrue\nTrue\nTrue\n3\n4\nTrue\n4\nFalse\nTrue\n6\n13\nTrue\nFalse\nFalse\nFalse\n2\nitem-3\n3\nTrue\nTrue\nTrue\n",
    );
}

#[test]
fn nested_private_types_bind_through_partials_generics_and_imports() {
    run_both(
        include_str!("compatibility/match/nested_access.csxx"),
        "14\n42\n5\n17\n91\n28\nFP16\n6\n31\n256\n15\n0\n37\n",
    );
}

#[test]
fn nested_interfaces_capture_outer_arguments_and_dispatch_by_arity() {
    run_both(
        include_str!("compatibility/match/nested_interface.csxx"),
        "6\n11\n13\n20\n",
    );
}

#[test]
fn private_nested_types_do_not_escape_their_declaring_scope() {
    reject(&[
        (
            "A a = new A(); bool x = a is A.B; class A { private class B {} }",
            "CSXX2017",
        ),
        (
            "A.B x = null; class A { private interface B {} }",
            "CSXX2017",
        ),
        (
            "A<int>.B x = null; class A<T> { interface B {} }",
            "CSXX2017",
        ),
        ("class A { public interface A {} }", "CSXX2002"),
        ("var a = new A.B(); class A { class B{} }", "CSXX2017"),
        (
            "var x = new A<int>.B<long>(); class A<T> { private class B<U>{} }",
            "CSXX2017",
        ),
        (
            "using V = A.B; System.Console.WriteLine(0); class A { class B{} }",
            "CSXX2017",
        ),
        (
            "using V = A<int>; var x = new V.B(); class A<T> { private class B{} }",
            "CSXX2017",
        ),
        (
            "using static A.B; F(); class A { static class B{ public static void F(){} } }",
            "CSXX2017",
        ),
        (
            "using static A; var x = new B(); class A { private class B{} }",
            "CSXX2003",
        ),
        (
            "A<int>.B.F(); class A<T> { static class B { public static void F(){} } }",
            "CSXX2017",
        ),
        (
            "var x = new A.B.C(); class A { class B { public class C{} } }",
            "CSXX2017",
        ),
        (
            "var x = nameof(A.B); class A { private class B{} }",
            "CSXX2017",
        ),
        (
            "var x = typeof(A.B) == typeof(A); class A { class B{} }",
            "CSXX2017",
        ),
        (
            "var x = new A(); class A { class B{} public B Get() => new B(); }",
            "inconsistent accessibility",
        ),
        (
            "var x = new A(); class A { class B{} public B[] Leak; }",
            "inconsistent accessibility",
        ),
        (
            "var x = new A(); public class A { internal class B{} public B Get()=>null; }",
            "inconsistent accessibility",
        ),
        (
            "var x = new A(); public class A { internal struct B{} public B Get()=>new B(); }",
            "inconsistent accessibility",
        ),
        (
            "var x = new A(); public class A { internal enum B { V } public B Get()=>B.V; }",
            "inconsistent accessibility",
        ),
        (
            "using static A.S; var x=Get(); class A { private struct S { public static int Get()=>42; } }",
            "CSXX2017",
        ),
        (
            "var x = new A<int>.B<string>.C<int>(); class A<T> { class B<U> { public class C<V> {} } }",
            "CSXX2017",
        ),
        (
            "var x = A<int>.B.F(); class A<T> { private static class B { public static int F()=>7; } }",
            "CSXX2017",
        ),
        (
            "var x = new A(); class A { class B{} internal void Set(B item){} }",
            "inconsistent accessibility",
        ),
        (
            "var x = new A(); class A { class B{} public class C : B{} }",
            "inconsistent accessibility",
        ),
        (
            "var x = new A(); class A { class B{} public Box<B[]> Get() => null; } class Box<T>{}",
            "inconsistent accessibility",
        ),
        (
            "var x = new A(); class A { private partial class B{} public partial class B{} }",
            "CSXX2002",
        ),
        ("var x = new A(); private class A{}", "CSXX1003"),
    ]);
}

#[test]
fn value_type_indexers_capture_writable_receivers_before_arguments() {
    run_both(
        include_str!("compatibility/match/struct_indexer.csxx"),
        "4\n15\n17\n11\n5\n4\n1\n3\n12\n1234\n10\n12\n13\n12\n15\n15\n23\n23\nready\nready\n",
    );
}

#[test]
fn struct_enumerators_have_one_cursor_and_cleanup_on_every_exit() {
    run_both(
        include_str!("compatibility/match/struct_foreach.csxx"),
        "10\n1\n5\n1\n2\n7\n10\n1\n11\n",
    );
}

#[test]
fn jagged_arrays_reject_sized_inner_ranks_and_missing_element_conversions() {
    reject(&[
        ("int[][] a = new int[3][2];", "CSXX1003"),
        ("int[][] a = new int[][3];", "CSXX1003"),
        ("int[2][] a;", "CSXX1003"),
        ("int[][] a = [[1], [], [null]];", "CSXX2003"),
        ("int[][] a = [[1], [2L]];", "CSXX2003"),
        (
            "using System; Span<int>[][] a = new Span<int>[2][];",
            "CSXX2028",
        ),
        ("F([[1], [2]]); void F<T>(T[] x) {}", "CSXX2014"),
    ]);
}

#[test]
fn jagged_arrays_preserve_aliases_lengths_and_null_rows() {
    run_both(
        include_str!("compatibility/match/jagged_arrays.csxx"),
        "length\n3\nTrue\n8\n12\nTrue\nTrue\n7\n7\n19\n3\n4\ndog\ncat\nnull\nbounds\n0\n45\n1\n2\n3\n3\n5\n8\n10\n31\n32\n",
    );
}

#[test]
fn pointer_dereference_applies_to_complete_postfix_operands() {
    run_both(
        include_str!("compatibility/match/pointer_projection.csxx"),
        "17\n51\n215\nTrue\n23\n56\n23\n24\nonce\n56\n56\n56\n56\n56\n56\nTrue\n8\n",
    );
}

#[test]
fn pointer_returning_calls_are_writable_places_and_evaluate_once() {
    run_both(
        include_str!("compatibility/match/pointer_call_target.csxx"),
        "12\n2\n52\n40\n5\n58\n723\n723\n9\n83\n83\n11\n20\n",
    );
}

#[test]
fn hidden_methods_keep_independent_slots_defaults_and_interface_maps() {
    run_both(
        r#"
using System;
var c = new Cell(); Console.WriteLine(c.call("hi").Item1);Console.WriteLine(c.call("hi",("a","b")).Item2);
var d = new D();
A a = d;
B b = d;
I i = d;
I j = new E();
Console.WriteLine(d.F());
Console.WriteLine(b.F());
Console.WriteLine(a.F());
Console.WriteLine(i.F());
Console.WriteLine(j.F());
Console.WriteLine(d.CallBase());
Console.WriteLine(D.Static());
Console.WriteLine(d.Other(6));
interface I { int F(); }
class A : I { public virtual int F()=>1; public static int Static()=>5; public int Other(int i)=>i; }
class B : A { public override int F()=>2; }
class C : B { public new virtual int F()=>3; public new static int Static()=>8; public int CallBase()=>base.F(); public int Other(string s)=>7; }
sealed class D : C { public override int F()=>4; }
sealed class E : C, I {}
abstract class M<T,U,V>{public abstract V forward(T x,U y);public V call(T x,U y)=>forward(x,y);}
sealed class Cell:M<string,(string,string)?,(string,string)> {
public override (string,string) forward(string input, (string,string)? z)=>z ?? (input,"z");
public new (string,string) call(string input, (string,string)? z=null)=>base.call(input,z);}
"#,
        "hi\nb\n4\n2\n2\n2\n3\n2\n8\n6\n",
    );
    reject(&[
        ("return; class C {public new new int M()=>1;}", "CSXX1003"),
        (
            "return; class A {public virtual int M()=>1;} class B:A {public new override int M()=>2;}",
            "CSXX1003",
        ),
        (
            "return; abstract class A {public abstract int M();} abstract class B:A {public new int M()=>2;}",
            "CSXX2020",
        ),
        (
            "return; class A {public virtual int M()=>1;} class B:A {public new int M()=>2;} class D:B{public override int M()=>3;}",
            "CSXX2020",
        ),
    ]);
}

#[test]
fn override_signatures_supply_defaults_and_names_without_reordering_slots() {
    run_both(
        r#"
using System;
var c=new Cell();
Base<int> b=c;
var d=new Leaf();
Console.WriteLine(c.forward(input:7));
Console.WriteLine(c.forward(state:2,input:3));
Console.WriteLine(b.forward(x:5));
Console.WriteLine(c.Apply(input:2,map:x=>x*3));
Console.WriteLine(c.Pack(1,2,3));
Console.WriteLine(d.forward(input:1));
Console.WriteLine(d.CallBase());
Console.WriteLine(c.Pick(1));
abstract class Base<T> {
    public abstract int forward(T x, int y=5);
    public abstract int Apply(T x, Func<T,int> fun, int y);
    public virtual int Pack(params int[] values)=>0;
    public virtual int Pick(int x)=>1;
}
class Cell:Base<int> {
    private const int Init=9;
    public override int forward(int input,int state=Init)=>input+state;
    public override int Apply(int input,Func<int,int> map,int h=4)=>map(input)+h;
    public override int Pack(int[] a)=>a.Length;
    public override int Pick(int x)=>2;
    public int Pick(long x)=>3;
}
sealed class Leaf:Cell {
    public int CallBase()=>base.forward(input:2);
}
"#,
        "16\n5\n10\n10\n3\n10\n11\n3\n",
    );
    reject(&[
        (
            "new C().F(x:1); class A {public virtual int F(int x)=>0;} class C:A{public override int F(int a)=>a;}",
            "CSXX2008",
        ),
        (
            "new C().F(1); class A {public virtual int F(int x,int y=3)=>2;} class C:A{public override int F(int a,int b)=>a+b;}",
            "CSXX2008",
        ),
    ]);
}

#[test]
fn nullable_tuples_format_plain_references_using_the_concrete_type() {
    run_both(
        r#"
using System;
RootCount();
void RootCount(){
    A x = new D();
    A y = null;
    I z = new B();
    (A,A)? a = (x,y);
    (I,A)? b = (z,new A());
    (Box<int>,A)? pair = (new Box<int>(),new D());
    Console.WriteLine(a.Value.ToString());
    Console.WriteLine(b.ToString());
    Console.WriteLine(pair.ToString());
    Console.WriteLine((Make(),(A)null).ToString());
    Console.WriteLine(A.Count);
}
A Make(){ A.Count++; return new A(); }
class A { public static int Count; }
sealed class D:A {}
interface I {}
sealed class B:I {}
class Box<T> {}
"#,
        "(D, )\n(B, A)\n(Box`1[System.Int32], D)\n(A, )\n1\n",
    );
}
