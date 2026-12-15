//! Native branch, nullable reference and rectangular storage regressions.
use std::{
    fs,
    process::{Command, Output},
};

fn invoke(source: &str, verb: &str, release: bool) -> Output {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("App.csxx"), source).unwrap();
    Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args([verb, "App.csxx"])
        .args(release.then_some("--release"))
        .env("CSXX_GC_STRESS", "1")
        .output()
        .unwrap()
}

fn profiles(source: &str, expected: &str) {
    for release in [false, true] {
        let out = invoke(source, "run", release);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{err}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{err}");
        assert!(!err.contains("invalid debug info"), "{err}");
    }
}

#[test]
fn shared_sources_preserve_order_and_skip_unselected_paths() {
    profiles(
        include_str!("compatibility/match/conditional_chain.csxx"),
        "skipped\nempty\nabsent\nready\n1\n42\n",
    );
    profiles(
        include_str!("compatibility/match/decisions.csxx"),
        "small\nmiddle\neven\nother\n5\n6\n6\n2\n8\nTrue\nFalse\n1\nFalse\nTrue\nsquare\n",
    );
    profiles(
        include_str!("compatibility/match/nullable.csxx"),
        "-1\nmissing\n1:first\n9\nJames\n0\nTrue\n",
    );
    profiles(
        include_str!("compatibility/match/rectangular_array.csxx"),
        "1,2 -> 42\n2:2x3=6\n61\n4\n9\n2\n",
    );
}

#[test]
fn conditional_temporaries_and_indexers_survive_collection() {
    profiles(
        r#"using System;
using System.Collections.Generic;
var words = new List<string>() { null, "right" };
var map = new Dictionary<string, string>();
map["left"] = null;
int calls = 0;
int i = 0;
words[i++] ??= Build.Text(++calls);
words[i++] ??= Build.Text(++calls);
map[Build.Key(ref calls)] ??= words[0];
map[Build.Key(ref calls)] ??= Build.Text(++calls);
string? empty = default;
for (int n = 0; n < 12; n++)
{
    string value = n is >= 0 && n < 12 ? Build.Text(n) : Build.Text(++calls);
    string message = (empty ?? value) + Build.Text(7);
    if (n == 11) Console.WriteLine(message);
}
Console.WriteLine($"{calls}:{i}:{map["left"]}:{words[1]}");
static class Build
{
    public static string Key(ref int calls) { calls++; return "left"; }
    public static string Text(int value)
    {
        string s = "n" + value;
        for (int j = 0; j < 5; j++) { string other = s + j; }
        return s;
    }
}"#,
        "n11n7\n3:2:n1:right\n",
    );
}

#[test]
fn matrix_worker_handoff_preserves_embedded_references() {
    profiles(
        r#"using System;
using System.Threading.Tasks;
var result = await Factory.Rows();
int i = 0;
do
{
    string temp = "extra" + ++i;
    if (i < 12) continue;
    break;
} while (true);
Console.WriteLine(result[1, 0].Text);
Factory.Set(ref result[1, 0], "changed");
Console.WriteLine(result[1, 0].Text);
struct Row { public string Text; }
static class Factory
{
    public static void Set(ref Row row, string value) { row.Text = value; }
    public static async Task<Row[,]> Rows()
    {
        var rows = new Row[2, 1];
        for (int i = 0; i < 2; i++) rows[i, 0].Text = "row" + i;
        return rows;
    }
}"#,
        "row1\nchanged\n",
    );
}

#[test]
fn diagnoses_bad_patterns_shapes_and_skipped_writes() {
    for (src, expected) in [
        (
            "switch (1) { case 1: default: break; }",
            "own switch section",
        ),
        (
            "var s = 1 switch { 1 => 1, 0x1 => 2, _ => 3 };",
            "duplicate switch arm",
        ),
        (
            "var s = 1 switch { 1 => 1, 1 when true => 2, _ => 3 };",
            "duplicate switch arm",
        ),
        ("var s = 1 switch { 1.0 => 1, _ => 3 };", "CSXX2003"),
        ("string s = null; s?.Length;", "CSXX1001"),
        (
            "class P { static int Main() { do { break; } while(true); } }",
            "CSXX2004",
        ),
        (
            include_str!("compatibility/reject/fallthrough.csxx"),
            "CSXX1003",
        ),
        (
            include_str!("compatibility/reject/skipped_assignment.csxx"),
            "CSXX2021",
        ),
        ("var a = 1 switch { 1 => 2 };", "discard arm"),
        (
            "var a = 1 switch { 1 => 2, 1 => 3, _ => 4 };",
            "duplicate switch arm",
        ),
        (
            "switch (1) { case 2: if (true) break; break; }",
            "trailing switch break",
        ),
        ("string a = null; var b = a ?? 1;", "CSXX2003"),
        ("int i = 2; i ??= 7;", "CSXX2007"),
        ("int? i = null;", "nullable value types"),
        (
            "struct Row {} class MainClass { static void Main() { Row? x = null; } }",
            "nullable value types",
        ),
        ("string s = null; var x = s?.Length;", "use ??"),
        ("var x = default;", "target type"),
        ("int[,] bad = {{1}, {1,2}};", "equal row lengths"),
        ("int[,] a = new int[1,2]; a[1] = 7;", "CSXX"),
        ("int[,] a = new int[-1,2];", "negative array length"),
        ("int[,] a = new int[1,2]; a[0,1] = false;", "CSXX2003"),
        (
            "int x; do { if (true) break; x = 1; } while(false); System.Console.WriteLine(x);",
            "CSXX2021",
        ),
    ] {
        let out = invoke(src, "check", false);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(expected) && !err.contains("panicked"),
            "{src}: {err}"
        );
    }
}

#[test]
fn checks_each_axis_before_flattening() {
    for (src, reason) in [
        (
            "int[,] a = new int[2,2]; a[0,2] = 7;",
            "array index out of bounds",
        ),
        (
            "int[,] a = new int[2,2]; a[1,-1] = 7;",
            "array index out of bounds",
        ),
        (
            "int[,] a = new int[0,3]; var x = a.GetLength(2);",
            "array dimension out of bounds",
        ),
        ("int[,] a = new int[50000,50000];", "array length overflow"),
        ("int[,] a = null; var x = a[0,0];", "null array reference"),
    ] {
        let out = invoke(src, "run", false);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(reason),
            "{src}: {err}"
        );
    }
}
