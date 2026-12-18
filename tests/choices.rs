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

#[test]
fn property_patterns_match_nested_extended_and_cached_reference_examples() {
    profiles(
        include_str!("compatibility/match/property_pattern.csxx"),
        "True\nTrue\nFalse\nTrue\nTrue\nFalse\nTrue\nTrue\nFalse\nTrue\nFalse\npaid\nguest\nabsent\nmatched\nTrue\n1\n",
    );
    profiles(
        include_str!("compatibility/match/property_pattern_getter.csxx"),
        "True\n1\nTrue\n2\npositive\n3\nTrue\n3\nTrue\n4\nTrue\n5\n",
    );
    profiles(
        include_str!("compatibility/match/property_pattern_guards.csxx"),
        "saved\n1\nsaved\n2\nTrue\n3\nupdated\n4\noriginal\n5\n0\n",
    );
}

#[test]
fn cached_property_values_survive_a_suspending_guard_and_reset_in_loops() {
    profiles(
        include_str!("compatibility/match/property_pattern_async.csxx"),
        "1-cached\n2-cached\n3-cached\n4-cached\n4\nTrue\n5\n",
    );
}

#[test]
fn property_patterns_guard_each_access_without_calling_user_equality() {
    profiles(
        r#"using System;
using System.Linq;
Node empty = null;
var node = new Node(1, null);
var rows = new[] { node, empty, new Node(2, node) };
int index = 0;
Console.WriteLine(empty is null && node is not null && rows[2] is { Child: not null });
Console.WriteLine(rows[index++] is { Child: null } or { Id: 99 });
Console.WriteLine(index);
Console.WriteLine(empty is { Fault: > 0 });
Console.WriteLine(node is { Child.Fault: > 0 });
Console.WriteLine(node is { Id: 0, Fault: > 0 });
Console.WriteLine(node is { Child: null } or { Fault: > 0 });
Console.WriteLine(node is { Fault: _ });
Console.WriteLine(rows.Where(row => row is { Child.Id: 1 }).Count());
try { Console.WriteLine(node is { Fault: > 0 }); }
catch (InvalidOperationException) { Console.WriteLine("caught"); }
sealed record Node(int Id, Node? Child)
{
    public int Fault => Crash();
    private int Crash() { throw new InvalidOperationException("getter"); }
    public bool Equals(Node? other) { throw new InvalidOperationException("equality"); }
    public override int GetHashCode() => Id;
}"#,
        "True\nTrue\n1\nFalse\nFalse\nFalse\nTrue\nTrue\n1\ncaught\n",
    );
}

#[test]
fn relational_null_patterns_do_not_become_identity_checks() {
    for (src, operator) in [
        (
            include_str!("compatibility/reject/property_pattern_relational_null.csxx"),
            ">",
        ),
        (
            include_str!("compatibility/reject/scalar_pattern_relational_null.csxx"),
            "<",
        ),
        (
            "Row x = null; switch (x) { case <= null: break; } record Row();",
            "<=",
        ),
        (
            "string[] x = null; var ok = x switch { >= null => true, _ => false };",
            ">=",
        ),
    ] {
        let out = invoke(src, "check", false);
        let err = String::from_utf8_lossy(&out.stderr);
        let expected =
            format!("error CSXX2007: cannot use '{operator} null' in a relational pattern");
        assert!(
            !out.status.success() && err.contains(&expected),
            "{src}: {err}"
        );
    }
}

#[test]
fn nested_switches_share_long_paths_without_deep_binding_chains() {
    let path = format!("{}Id", "Next.".repeat(55));
    let mut expr = "7".to_owned();
    for _ in 0..3 {
        expr = format!("node switch {{ {{ {path}: 0 }} or {{ {path}: 1 }} => {expr}, _ => 0 }}");
    }
    let source = format!(
        "using System;
        Node node = null;
        for (int round = 0; round < 2; round++)
        {{
            int yes = {expr};
            Console.WriteLine(yes);
            node = new Node(1, null);
            for (int i = 0; i < 55; i++) node = new Node(0, node);
        }}
        record Node(int Id, Node Next);"
    );
    profiles(&source, "0\n7\n");
}

#[test]
fn nested_property_clauses_accept_the_full_member_limit() {
    let mut clause = "{ Id: > 0 }".to_owned();
    let tail = ", Id: > 0".repeat(63);
    for _ in 0..4 {
        clause = format!("{{ Child: {clause}{tail} }}");
    }
    let out = invoke(
        &format!("Row x = null; bool ok = x is {clause}; record Row(int Id, Row Child);"),
        "check",
        false,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn property_pattern_diagnostics_name_the_source_member_and_reject_bindings() {
    for (src, expected) in [
        (
            include_str!("compatibility/reject/property_pattern_missing.csxx"),
            ":2:23: error CSXX2017: 'Row' has no field or property 'Unknown'",
        ),
        (
            include_str!("compatibility/reject/property_pattern_private.csxx"),
            ":2:23: error CSXX2017: 'Row.Secret' is private",
        ),
        (
            include_str!("compatibility/reject/property_pattern_mismatch.csxx"),
            ":2:27: error CSXX2003",
        ),
        (
            "var x = new Row(3) is Row { Id: 3 }; record Row(int Id);",
            "without a type",
        ),
        (
            "var x = new Row(3) is { Id: 3 } other; record Row(int Id);",
            "or binding",
        ),
        (
            "var x = new Row(3) is { Id: var n }; record Row(int Id);",
            "variable bindings are unsupported",
        ),
        (
            "var x = new Row(3) is { Id: [3] }; record Row(int Id);",
            "list patterns are unsupported",
        ),
        (
            "var x = new Row(3) is { 3 }; record Row(int Id);",
            "member name and ':'",
        ),
        (
            "var x = new Row(3) is { Id[0]: 3 }; record Row(int Id);",
            "requires a field or property name",
        ),
        (
            "var x = new Row(3) is { Id.Missing: 3 }; record Row(int Id);",
            "has no field 'Missing'",
        ),
        (
            "var x = new Row(3) is { Id: null }; record Row(int Id);",
            "cannot convert 'null' to 'int'",
        ),
        (
            "Row row; var ok = row is { Id: _ }; record Row(int Id);",
            "CSXX2021",
        ),
    ] {
        let out = invoke(src, "check", false);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(expected) && !err.contains("#input"),
            "{src}: {err}"
        );
    }
    let members = "Id: 1, ".repeat(65);
    let out = invoke(
        &format!("var yes = new Row(1) is {{ {members} }}; record Row(int Id);"),
        "check",
        false,
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && err.contains("64 members"), "{err}");
    let path = "Child.".repeat(64);
    let out = invoke(
        &format!("Row x = null; bool ok = x is {{ {path}Id: 1 }}; record Row(int Id, Row Child);"),
        "check",
        false,
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && err.contains("64 distinct member paths"),
        "{err}"
    );
}
