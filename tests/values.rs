//! Check value semantics and native failures in the same binaries at -O0 and -O2.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

const VALUES: &str = r#"using System;

var readings = new Reading[2];
if (args.Length != 0) {
    if (args[0] == "null-string") Console.WriteLine(readings[0].Label.Length);
    if (args[0] == "null-array") {
        int[] missing = null;
        Console.WriteLine(missing[0]);
    }
    if (args[0] == "negative") {
        int size = -1;
        Console.WriteLine(new int[size].Length);
    }
    if (args[0] == "overflow") Console.WriteLine(Math.Abs(-2147483648));
    Console.WriteLine(readings[int.Parse(args[0])].Point.X);
    return;
}

// Resolve the entire target once, before evaluating the right operand.
int cursor = 0;
readings[cursor++].Point.X += cursor;
var alias = readings;
alias[0].Point.Y = 4;
var copy = readings[0];
copy.Point.X++;
Console.WriteLine(cursor);
Console.WriteLine(readings[0].Point.X);
Console.WriteLine(copy.Point.X);
Console.WriteLine(copy.Point.Y);
Console.WriteLine(readings == alias && readings != new Reading[2]);

var p = new Point { Y = 4.0, X = 3f };
Console.WriteLine(Geometry.Norm(p));
Console.WriteLine(Math.Abs(-2.5f));
Console.WriteLine(Math.Min(1.25, 2));
Console.WriteLine(Math.Max(-10, 7L));
var numbers = new[] { 1, 1.5f, 2e0 };
Console.WriteLine(numbers[1] / numbers[2]);

int[] sequence = { 1, 2, 3 };
int sum = 0;
foreach (var item in sequence) {
    sequence = new int[0];
    if (item == 2) continue;
    sum += item;
}
Console.WriteLine(sum);
Console.WriteLine(sequence.Length);

Console.WriteLine(copy.Label == null);
copy.Label += "A🚀";
copy.Label += "B";
Console.WriteLine(copy.Label.Length);
Console.WriteLine(copy.Label == "A🚀B");

struct Reading { public Point Point; public string Label; }
struct Point { public float X; public double Y; }
static class Geometry {
    public static double Norm(Point p) => Math.Sqrt(p.X * p.X + p.Y * p.Y);
}
"#;

#[test]
fn native_values_and_runtime_checks() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Values.csxx"), VALUES).unwrap();
    for profile in ["Debug", "Release"] {
        let mut build = Command::new(env!("CARGO_BIN_EXE_csxx"));
        build.current_dir(dir.path()).args(["build", "Values.csxx"]);
        if profile == "Release" {
            build.arg("--release");
        }
        let output = build.output().unwrap();
        assert!(output.status.success(), "{profile}: {output:?}");
        let exe = dir
            .path()
            .join("bin")
            .join(profile)
            .join(format!("Values{EXE_SUFFIX}"));
        let output = Command::new(&exe).output().unwrap();
        assert!(output.status.success(), "{profile}: {output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            concat!(
                "1\n1\n2\n4\nTrue\n",
                "5\n2.5\n1.25\n7\n0.75\n",
                "4\n0\n",
                "True\n4\nTrue\n",
            ),
            "{profile}"
        );
        for (arg, reason) in [
            ("-1", "array index out of bounds"),
            ("2", "array index out of bounds"),
            ("negative", "negative array length"),
            ("null-string", "null string reference"),
            ("null-array", "null array reference"),
            ("overflow", "absolute value overflow"),
        ] {
            let result = Command::new(&exe).arg(arg).output().unwrap();
            assert_eq!(result.status.code(), Some(1), "{profile} {arg}: {result:?}");
            assert!(
                String::from_utf8_lossy(&result.stderr).contains(reason),
                "{profile} {arg}: {result:?}"
            );
        }
    }
}

#[test]
fn plain_array_store_checks_after_the_rhs_but_compound_loads_first() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"using System;
int[] items = new int[0];
if (args[0] == "null") items = null;
if (args[1] == "=") Probe.Target(items)[Probe.Index()] = Probe.Value();
else Probe.Target(items)[Probe.Index()] += Probe.Value();

static class Probe {
    public static int[] Target(int[] items) { Console.Write("array "); return items; }
    public static int Index() { Console.Write("index "); return 0; }
    public static int Value() { Console.Write("value"); return 7; }
}"#;
    fs::write(dir.path().join("Order.csxx"), source).unwrap();
    for profile in ["Debug", "Release"] {
        let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["build", "Order.csxx"])
            .args((profile == "Release").then_some("--release"))
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        let exe = dir.path().join(format!("bin/{profile}/Order{EXE_SUFFIX}"));
        for (input, message) in [
            ("null", "null array reference"),
            ("empty", "array index out of bounds"),
        ] {
            for (op, expected) in [("=", "array index value"), ("+=", "array index ")] {
                let result = Command::new(&exe).args([input, op]).output().unwrap();
                assert_eq!(result.status.code(), Some(1), "{result:?}");
                assert_eq!(result.stdout, expected.as_bytes(), "{profile} {input} {op}");
                assert!(
                    String::from_utf8_lossy(&result.stderr).contains(message),
                    "{result:?}"
                );
            }
        }
    }
}

#[test]
fn type_and_storage_errors_are_rejected_before_codegen() {
    let dir = tempfile::tempdir().unwrap();
    for (source, code) in [
        ("float n = 1.0;", "CSXX2003"),
        ("var n = System.Math.Sqrt(true);", "CSXX2003"),
        ("var xs = new[] { 1, false };", "CSXX2003"),
        ("var xs = new int[-1];", "CSXX2010"),
        ("int[] xs = { 1 }; xs[false]++;", "CSXX2003"),
        ("int[] xs = { 1 }; xs.Length = 2;", "CSXX2010"),
        ("foreach (var x in new[] { 1 }) x++;", "CSXX2010"),
        ("var p = new P(); struct P { public int X, X; }", "CSXX2002"),
        (
            "var p = new P { X = 1, X = 2 }; struct P { public int X; }",
            "CSXX2002",
        ),
        (
            "var p = new P { Y = 1 }; struct P { public int X; }",
            "CSXX2010",
        ),
        ("new P().X++; struct P { public int X; }", "CSXX2010"),
        (
            "var a = new A(); struct A { public B B; } struct B { public A A; }",
            "CSXX2010",
        ),
    ] {
        fs::write(dir.path().join("Values.csxx"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Values.csxx"])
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
fn large_inline_layouts_fail_before_generating_gc_maps() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Layout.csxx");
    let mut source = String::from("return 0; struct S0 { public string Name; }\n");
    for i in 1..=30 {
        source.push_str(&format!("struct S{i} {{ public S{} A, B; }}\n", i - 1));
    }
    fs::write(&path, source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .arg("emit-ir")
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("inline value layout limit"));
}
