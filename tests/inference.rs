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
        ("CSXX2014", "class C { public virtual T M<T>(T x) => x; }"),
        ("CSXX1002", "interface I { T M<T>(T x); }"),
        (
            "CSXX2024",
            "using System.Threading.Tasks; C.Echo(new C()); class C { public static async Task<T> Echo<T>(T x) => x; }",
        ),
        (
            "CSXX2024",
            "using System.Threading.Tasks; C.Echo(new int[1]); class C { public static async Task<T> Echo<T>(T x) => x; }",
        ),
    ] {
        fs::write(dir.path().join("Invalid.csxx"), source).unwrap();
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
