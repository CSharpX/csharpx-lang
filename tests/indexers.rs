use std::{fs, process::Command};

#[test]
fn capture_indices_once_in_order_and_select_the_matched_setter() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Index.csxx");
    fs::write(
        &src,
        r#"
using System;
var g = new Grid();
int i = 1;
Console.WriteLine(Grid.Receiver(g)[Grid.Index(i++)] += Grid.Rhs());
Console.WriteLine(Grid.Trace);
Console.WriteLine(i);
Grid.Trace = 0;
Console.WriteLine(g[3] = 77);
Console.WriteLine(Grid.Trace);
Grid.Trace = 0;
Console.WriteLine(g[1]++);
Console.WriteLine(++g[1]);
Console.WriteLine(Grid.Trace);
Grid.Trace = 0;
g[1L] = 20;
Console.WriteLine(g[1L]);
Console.WriteLine(g[1, 2]);
g[1, 2] = 9;
Console.WriteLine(g.N);
Grid.Trace = 0;
try { Grid.Receiver(g)[Grid.Index(1),Grid.Fail()] = Grid.Rhs(); }
catch (Exception) { Console.WriteLine(Grid.Trace); }
Grid.Trace = 0;
try { Grid.Receiver(g)[Grid.Index(1)] += Grid.Fail(); }
catch (Exception) { Console.WriteLine(Grid.Trace); }
Grid.Trace = 0;
var box = new Box<string>();
Console.WriteLine(box[0] ??= Grid.Text());
Console.WriteLine(box[0] ??= Grid.Text());
Console.WriteLine(Grid.Trace);
var many = new Many();
many[1, 2, 3] = 7;
Console.WriteLine(many[3, 4, 5, 6]);
many[1] += 10;
Console.WriteLine(many[1, 2]);
public class Grid {
    public static int Trace;
    public int N = 5;
    public static Grid Receiver(Grid item) { Append(1); return item; }
    public static int Index(int i) { Append(2); return i; }
    public static int Rhs() { Append(4); return 6; }
    public static int Fail() { Append(6); throw new Exception("oops"); }
    public static string Text() { Append(7); return "ok"; }
    public static void Append(int n) { Trace = Trace * 10 + n; }
    public int this[int i] {
        get { Append(3); return N; }
        set { Append(5); N = value; }
    }
    public int this[long i] { get => N; set => N = 3 * value; }
    public int this[int i, int j] { get => N + i + j; set => N = value + i; }
}
public class Box<T> {
    private T item;
    public T this[int i] { get => item; set => item = value; }
}
public class Many {
    private int n;
    public int this[params long[] indices] {
        get => n + indices.Length;
        set => n = value + (int)indices[0];
    }
}"#,
    )
    .unwrap();
    for release in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_csxx"));
        command.arg("run").arg(&src);
        if release {
            command.arg("--release");
        }
        let out = command.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            "11\n12345\n2\n77\n5\n77\n79\n3535\n60\n63\n10\n126\n1236\nok\nok\n7\n12\n22\n"
        );
    }
}

#[test]
fn reject_invalid_indexer_usage() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Index.csxx");
    for (body, statement, needle) in [
        ("public int this[int i] => i;", "x[1] = 7;", "read-only"),
        (
            "public int this[int i] { get => i; private set {} }",
            "x[1] = 3;",
            "inaccessible",
        ),
        (
            "public int this[int i] => i;",
            "var bad = x[\"s\"];",
            "CSXX",
        ),
        ("public int this[int i] => i;", "A.ByRef(ref x[0]);", "CSXX"),
        (
            "public int this[int i] { get => i; set {} }",
            "x[0] = \"oops\";",
            "CSXX",
        ),
        ("public static int this[int i] => i;", "", "CSXX"),
        ("public int this[ref int i] => i;", "", "CSXX"),
    ] {
        fs::write(&src, format!("var x = new A(); {statement}\npublic class A {{ {body} public static void ByRef(ref int v) {{}} }}")).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("check")
            .arg(&src)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && err.contains(needle),
            "{body} {statement}: {err}"
        );
    }
}

#[test]
fn array_rank_diagnostics_happen_after_resolving_the_receiver() {
    let temp = tempfile::tempdir().unwrap();
    let src = temp.path().join("Rank.csxx");
    for source in [
        "var a = new int[2]; a[0,1,2] = 0;",
        "var a = new int[2,3]; var n = a[0,1,2];",
        "var a = new int[2,3]; a[0,1,2]++;",
    ] {
        fs::write(&src, source).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("check")
            .arg(&src)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains("CSXX2010") && err.contains("3 indices"),
            "{source}: {err}"
        );
    }
}

#[test]
fn value_type_indexer_writes_need_an_accessible_setter_and_real_storage() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Index.csxx");
    let indexer = "public int this[int i] { get => i; set {} }";
    for (body, statement, needle) in [
        (
            "public int this[int i] => i;",
            "var x = new A(); x[0] = 7;",
            "read-only",
        ),
        (
            "public int this[int i] { get => i; private set {} }",
            "var x = new A(); x[0]++;",
            "inaccessible",
        ),
        (indexer, "new A()[0] = 1;", "CSXX2010"),
        (
            indexer,
            "var a = new A[1]; foreach(var x in a) x[0] = 3;",
            "CSXX2010",
        ),
        (indexer, "var x = new A(); A.ByRef(ref x[0]);", "CSXX2010"),
        ("public static int this[int i] => i;", "", "CSXX1003"),
    ] {
        fs::write(
            &src,
            format!(
                "{statement}\npublic struct A {{ {body} public static void ByRef(ref int v) {{}} }}"
            ),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("check")
            .arg(&src)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(needle) && !err.contains("#members"),
            "{statement} {body}: {err}"
        );
    }
}
