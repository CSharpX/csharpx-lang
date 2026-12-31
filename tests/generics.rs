//! Cross-file generic calls must produce ordinary executable native code.
use std::{fs, process::Command};

#[test]
fn explicit_generic_methods_across_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Generic.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"/>"#,
    )
    .unwrap();
    fs::write(
        root.join("Algorithms.csxx"),
        r#"
        public static class Algorithms {
            public static T First<T>(T[] items) => items[0];
            public static T Identity<T>(T item) => item;
            public static U Second<T, U>(T a, U b) => Identity<U>(b);
            public static void Swap<T>(T[] items, int i, int j) {
                T tmp = items[i];
                items[i] = items[j];
                items[j] = tmp;
            }
            public static T[] Copy<T>(T[] items) {
                T[] result = new T[items.Length];
                int i = 0;
                foreach (T item in items) result[i++] = Identity<T>(item);
                return result;
            }
            public static T Repeat<T>(T x, int n) {
                if (n == 0) return x;
                return Repeat<T>(x, n - 1);
            }
        }
    "#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
        using System;
        int[] values = { 1, 2 };
        var copy = Algorithms.Copy<int>(values);
        Algorithms.Swap<int>(copy, 0, 1);
        Console.WriteLine(Algorithms.First<int>(values));
        Console.WriteLine(Algorithms.First<int>(copy));
        var names = new[] { "CSharpX", "LLVM" };
        Console.WriteLine(Algorithms.First<string>(names));
        Console.WriteLine(Algorithms.Second<int, double>(1, 2.5));
        Console.WriteLine(Algorithms.Repeat<bool>(true, 3));
        var point = new Point { X = (Algorithms.Identity<int>(42)) };
        Console.WriteLine(Algorithms.First<Point>(new[] { point }).X);
        struct Point { public int X; }
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["run", "--release"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"1\n2\nCSharpX\n2.5\nTrue\n42\n");
}

#[test]
fn constrained_reference_equality_survives_specialization_and_capture() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Identity.csxx"),
        r#"using System;
var first = new Key(7);
var copy = first with { };
Console.WriteLine(new Pair<Key>(first, copy).Same);
Console.WriteLine(new Pair<Key>(first, first).Same);
Console.WriteLine(Compare.Same(ref first, ref copy));
Console.WriteLine(Compare.SameElements(new[] { first, copy }));
Console.WriteLine(Compare.Captured(first, copy));
Console.WriteLine(Compare.Captured(first, first));
Console.WriteLine(first == copy);

record Key(int Id);
class Result
{
    public bool Same;
    public Result(bool same) { Same = same; }
}
class Pair<T> : Result where T : class
{
    public Pair(T first, T second) : base(first == second) { }
}
static class Compare
{
    public static bool Same<T>(ref T a, ref T b) where T : class => a == b;
    public static bool SameElements<T>(T[] items) where T : class => items[0] == items[1];
    public static bool Captured<T>(T a, T b) where T : class
    {
        Func<T, bool> same = candidate => candidate == a;
        return same(b);
    }
}
"#,
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Identity.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(
            output.stdout,
            b"False\nTrue\nFalse\nFalse\nFalse\nTrue\nTrue\n"
        );
    }
}

#[test]
fn generic_null_comparisons_keep_value_side_effects_and_faults() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Null.csxx"),
        r#"using System;
int next = 0;
var data = new[] { new Row { Name = "keep" + next } };
Console.WriteLine(Check.Missing(data, ref next));
Console.WriteLine(next);
try { Console.WriteLine(Check.Missing(data, ref next)); }
catch (IndexOutOfRangeException) { Console.WriteLine("range"); }
Console.WriteLine(next);
var child = new Child();
Console.WriteLine(Check.Different<Parent, Child>(child, child));
Console.WriteLine(Check.Different(child, data));
Console.WriteLine(Check.Different<Child, string>(null, null));
Console.WriteLine(data[0].Name);
struct Row { public string Name; }
class Parent { }
class Child : Parent { }
static class Check
{
    public static bool Missing<T>(T[] data, ref int next) => data[next++] == null;
    public static bool Different<T, U>(T a, U b) where T : class where U : class => a != b;
}
"#,
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Null.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(
            output.stdout,
            b"False\n1\nrange\n2\nFalse\nTrue\nFalse\nkeep0\n"
        );
    }
}

#[test]
fn equality_rejects_invalid_bounds_even_for_unused_generic_methods() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        "return; interface I {} class G<T> where T : I { public bool Same(T a, T b) => a == b; }",
        "return; class G<T> where T : struct { public bool Present(T value) => value != null; }",
        "return; class A {} class B {} class G<U> where U : A {
            public bool Same<T>(T a, U b) where T : B => a == b;
        }",
        "return; class A {} class G<T> where T : A { public bool Same(T a, string b) => a == b; }",
    ] {
        fs::write(dir.path().join("Bad.csxx"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("CSXX2007"),
            "{source}: {output:?}"
        );
    }
}

#[test]
fn concrete_numeric_calls_do_not_enable_unconstrained_arithmetic() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Bad.csxx"),
        "var n = Numbers.Twice<int>(3);
        class Numbers { public static T Twice<T>(T x) => x + x; }",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["check", "Bad.csxx"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("Bad.csxx:2:"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("CSXX2007"));
}

#[test]
fn inherited_static_generic_methods_preserve_receivers_and_type_arguments() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Inheritance.csxx"),
        r#"using System;
using Demo;
Console.WriteLine(B.Identity<int>(1));
Console.WriteLine(B.Identity(1));
Console.WriteLine(Demo.B.Identity<string>("one"));
Console.WriteLine(B.FromBase(42));
Console.WriteLine(new B().Repeat(2));
Console.WriteLine(new Middle<string>().Repeat("two"));
Console.WriteLine(B.Wrapped<long>(77L));
namespace Demo {
    class B : Middle<int>, I {
        public static int FromBase(int input) => Protected<int>(input);
        public static int Identity(int input) => input + 1;
        public static U Wrapped<U>(U input) => Identity<U>(input);
    }
    interface I {}
    class Middle<V> : Root {
        public V Repeat(V value) => Identity<V>(value);
    }
    class Root {
        public static T Identity<T>(T input) => input;
        protected static T Protected<T>(T input) => Identity<T>(input);
    }
}
"#,
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Inheritance.csxx"])
            .args(profile)
            .output()
            .unwrap();
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(output.stdout, b"1\n2\none\n42\n2\ntwo\n77\n");
    }
}

#[test]
fn inherited_generic_lookup_checks_access_shadowing_arity_and_cycles() {
    let dir = tempfile::tempdir().unwrap();
    for (source, code) in [
        (
            "B.Id<int>(1); class A { private static T Id<T>(T x) => x; } class B : A {}",
            "CSXX2008",
        ),
        (
            "B.Id<int>(1); class A { protected static T Id<T>(T x) => x; } class B : A {}",
            "CSXX2008",
        ),
        (
            "B.Id(null); class A { public static T Id<T>(T x) => x; } class B : A {}",
            "CSXX2014",
        ),
        (
            "B.Id<int, int>(1); class A { public static T Id<T>(T x) => x; } class B : A {}",
            "CSXX2014",
        ),
        (
            "int B = 1; B.Id<int>(1); class A { public static T Id<T>(T x) => x; } class B : A {}",
            "CSXX2008",
        ),
        (
            "return; class A { public static T Util<T>(T x) => x; }
             class B : A { int F() => Util.Read(); }
             class Util { public static int Read() => 42; }",
            "CSXX2008",
        ),
        ("B.Id<int>(1); class B : A {} class A : B {}", "CSXX2020"),
        (
            "B.Id<int>(1); interface I {} class B : I {} class A { public static T Id<T>(T x) => x; }",
            "CSXX2014",
        ),
    ] {
        fs::write(dir.path().join("Bad.csxx"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(code),
            "{source}: {output:?}"
        );
    }
}

#[test]
fn cast_of_a_generic_invocation_binds_before_binary_operators() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Read.csxx");
    fs::write(
        &path,
        r#"using System;
var r = new Reader();
Console.WriteLine(r.Load((Half)19.0f));
Console.WriteLine(3 * (float)r.Get<System.Half>((Half)2.0f) + 5);
Console.WriteLine((long)Reader.Identity<Reader>(r).Number + 3);
Console.WriteLine((int)3.75 < 4 && 9 > (2));
Console.WriteLine((float)new Reader().Get /* < */ < Half /* > */ > ((Half)4.0f));
class Reader {
    public int Number => 12;
    public float Load(Half i) => (float)this.Get<Half>(i) + (float)Get<Half>(i);
    public T Get<T>(T value) => value;
    public static T Identity<T>(T value) => value;
}
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .arg("run")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        "38\n11\n15\nTrue\n4\n"
    );
}
