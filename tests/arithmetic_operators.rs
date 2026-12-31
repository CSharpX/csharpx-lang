use std::{fs, process::Command};

#[test]
fn operators_bind_once_in_order_and_rank_both_operands() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Operators.csxx");
    fs::write(
        &src,
        r#"
using System;
using Lib;
var first = Box.Make(2) + Box.Make(5) * 3;
Console.WriteLine(Box.Trace);
Console.WriteLine(first.N);
first += new Box(2);
first *= 2;
Console.WriteLine(first.N);
Console.WriteLine((5 - first).N);
Console.WriteLine((-first).N);
Console.WriteLine((+first).N);
Console.WriteLine((first * 0.5).N);
Console.WriteLine((first % 5).N);
var p = new Point(3) + new Point(7);
Console.WriteLine(p.X);
Console.WriteLine(2 + new Point(4));
Console.WriteLine(new Left() + new Right());
var boxes = new Box[] { new Box(6) };
int index = 0;
boxes[index++] *= 4;
Console.WriteLine(index * 100 + boxes[0].N);
namespace Lib {
    public sealed class Box {
        public int N;
        public static int Trace;
        public Box(int n) { N = n; }
        public static Box Make(int n) { Trace = Trace * 10 + n; return new Box(n); }
        public static Box operator +(Box a, Box b) => new Box(a.N + b.N);
        public static Box operator *(Box a, double b) => new Box(1000);
        public static Box operator *(Box a, int b) => new Box(a.N * b);
        public static Box operator -(int a, Box b) => new Box(a - b.N);
        public static Box operator -(Box a) => new Box(-a.N);
        public static Box operator +(Box a) => a;
        public static Box operator %(Box a, int b) => new Box(a.N % b);
    }
    public readonly record struct Point(int X) {
        public static Point operator +(Point a, Point b) => new Point(a.X + b.X);
        public static int operator +(long x, Point b) => (int)x + b.X;
    }
    public class Left {}
    public class Right {
        public static int operator +(Left a, Right b) { return 99; }
    }
}"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .arg("run")
        .arg(&src)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        out.stdout,
        b"25\n17\n38\n-33\n-38\n38\n1000\n3\n10\n6\n99\n124\n"
    );
}

#[test]
fn reject_invalid_or_ambiguous_declarations() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Operators.csxx");
    for (source, diagnostic) in [
        (
            "class A { private static A operator +(A a, A b) => a; }",
            "public static",
        ),
        (
            "class A { public A operator +(A a, A b) => a; }",
            "public static",
        ),
        (
            "class A { public static void operator +(A a, A b) {} }",
            "return value",
        ),
        (
            "class A { public static int operator +(int a, int b) => a; }",
            "declaring type",
        ),
        (
            "class A { public static A operator *(A a) => a; }",
            "with arity 1",
        ),
        (
            "class A { public static A operator +(A a, int b = 1) => a; }",
            "required value",
        ),
        (
            "class A { public static A operator +(A a, ref int b) => a; }",
            "required value",
        ),
        (
            "class A { public static A op_Addition(A a, A b) => a; }",
            "",
        ),
        (
            "class A { public static A operator +(A a, B b) => a; } class B { public static A operator +(A a, B b) => a; }",
            "ambiguous operator",
        ),
    ] {
        let prefix = if source.contains("class B") {
            "var bad = new A() + new B();"
        } else if source.contains("op_Addition") {
            "var bad = new A() + new A();"
        } else {
            "System.Console.WriteLine(1);"
        };
        fs::write(&src, format!("{prefix}\n{source}")).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("check")
            .arg(&src)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && err.contains(diagnostic),
            "{source}: {err}"
        );
    }
}
