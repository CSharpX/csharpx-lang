//! Definite assignment is checked on typed, ordered expressions before codegen.
use std::{fs, process::Command};

#[test]
fn assigned_values_survive_forwarding_branches_and_cleanup_in_both_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"using System;
int n;
Sample.Forward(out n);
Sample.Bump(ref n);
Console.WriteLine(n);
Sample.Branch(args.Length == 0, out var branch);
Console.WriteLine(branch);
Sample.Finish(out int last);
Console.WriteLine(last);
Sample.Recover(true, out var recovered);
Console.WriteLine(recovered);
int loop;
for (;;) {
    try { break; }
    finally { loop = 10; }
}
Console.WriteLine(loop);
bool flag = args.Length == 0;
if ((flag && Sample.Try(out var value)) == true) Console.WriteLine(value);
if (!flag || !Sample.Try(out var other)) return;
Console.WriteLine(other);

static class Sample {
    public static void Forward(out int x) { Try(out x); }
    public static bool Try(out int x) { x = 41; return true; }
    public static void Bump(ref int x) => x++;
    public static void Branch(bool flag, out int x) {
        if (flag) { x = 7; return; }
        x = 6;
    }
    public static void Finish(out int x) {
        try { return; }
        finally { x = 8; }
    }
    public static void Recover(bool fail, out int x) {
        try {
            if (fail) throw new Exception("failed");
            x = 0;
        }
        catch (Exception) { x = 9; }
    }
}
"#;
    fs::write(dir.path().join("Flow.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Flow.csxx"])
            .args(profile)
            .output()
            .unwrap();
        assert!(result.status.success(), "{profile:?}: {result:?}");
        assert_eq!(result.stdout, b"42\n7\n8\n9\n10\n41\n41\n");
    }
}

fn check(cases: &[&str], diagnostic: Option<&str>) {
    let dir = tempfile::tempdir().unwrap();
    for source in cases {
        fs::write(dir.path().join("Flow.csxx"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Flow.csxx"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        if let Some(expected) = diagnostic {
            assert_eq!(result.status.code(), Some(1), "{source}: {result:?}");
            assert!(
                stderr.contains("CSXX2021") && stderr.contains(expected),
                "{source}: {stderr}"
            );
        } else {
            assert!(result.status.success(), "{source}: {stderr}");
        }
    }
}

#[test]
fn discarded_outputs_have_distinct_traced_storage_and_respect_underscore_bindings() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Discards.csxx"),
        r#"using System;
using System.Collections.Generic;
var names = new Dictionary<int, string>();
names.Add(1, "value");
if (!names.TryGetValue(1, out _) || names.TryGetValue(2, out var _)) return 1;
for (int i = 0; i < 32; i++)
{
    if (Output.Make(i, out _, out _) != "first" + i + "/second" + i) return 2;
    if (Output.Make(i, out Payload _, out var _) != "first" + i + "/second" + i) return 3;
}
var field = new Output();
field.Update();
Console.WriteLine(field._);
Func<string, bool> parse = text => int.TryParse(text, out _);
Console.WriteLine(parse("7"));
{
    int _ = 1;
    Action assign = () => int.TryParse("42", out _);
    assign();
    int.TryParse("9", out var _);
    Console.WriteLine(_);
}
return 0;

struct Payload { public string Text; }
class Output
{
    public int _;
    public void Update()
    {
        int.TryParse("37", out _);
        int.TryParse("99", out int _);
    }
    public static string Make(int i, out Payload first, out Payload second)
    {
        first = new Payload { Text = "first" + i };
        second = new Payload { Text = "second" + i };
        return first.Text + "/" + second.Text;
    }
}
"#,
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Discards.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(output.stdout, b"37\nTrue\n42\n");
    }
}

#[test]
fn discard_syntax_cannot_hide_invalid_out_arguments() {
    let dir = tempfile::tempdir().unwrap();
    for (source, code) in [
        (r#"int.TryParse("42", out _); int x = _;"#, "CSXX2005"),
        (r#"int.TryParse("42", out var _); int x = _;"#, "CSXX2005"),
        (r#"int.TryParse("42", out int _); int x = _;"#, "CSXX2005"),
        (r#"int.TryParse("42", out _); int _ = 1;"#, "CSXX2005"),
        (
            r#"int.TryParse("42", out _); int.TryParse("7", out var @_);"#,
            "CSXX2005",
        ),
        (
            r#"{ int.TryParse("42", out _); } int.TryParse("7", out var @_);"#,
            "CSXX2005",
        ),
        (
            r#"System.Action f = () => int.TryParse("3", out _); int.TryParse("4", out var @_); f();"#,
            "CSXX2005",
        ),
        (
            r#"new C().Run(); class C { public int _; public void Run() { int.TryParse("1", out _); int.TryParse("2", out var @_); } }"#,
            "CSXX2005",
        ),
        (
            r#"new C().Run(); class C { public int _; public void Run() { int.TryParse("1", out @_); int.TryParse("2", out var @_); } }"#,
            "CSXX2005",
        ),
        (
            r#"(_, var b) = new R(1, 2); int.TryParse("3", out var @_); record R(int A, int B);"#,
            "CSXX2005",
        ),
        (
            r#"if (true) int.TryParse("3", out var @_); int x = _;"#,
            "CSXX2005",
        ),
        (
            r#"while (int.TryParse("", out var @_)) {} int x = _;"#,
            "CSXX2005",
        ),
        (
            r#"do {} while (int.TryParse("", out var @_)); int x = _;"#,
            "CSXX2005",
        ),
        (
            r#"foreach (var ok in new[] { int.TryParse("", out var @_) }) {} int x = _;"#,
            "CSXX2005",
        ),
        (r#"int.TryParse("42", out @_);"#, "CSXX2005"),
        (r#"long _ = 0; int.TryParse("42", out _);"#, "CSXX2003"),
        (r#"int.TryParse("42", out long _);"#, "CSXX2021"),
        (
            "C.F(out _); class C { public static void F(ref int n) {} }",
            "CSXX2021",
        ),
        (
            "C.F(ref _); class C { public static void F(ref int n) {} }",
            "CSXX2005",
        ),
        (
            "C.F(out _); class C { public static void F(out int n) {} }",
            "CSXX2021",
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
fn reads_require_prior_assignment_on_every_reachable_path() {
    check(
        &[
            "int x; System.Console.WriteLine(x);",
            "int x; x = x + 1;",
            "int x; x++;",
            "int x; if (args.Length > 0) x = 1; x += 1;",
            "int x; unsafe { int* p = &x; }",
            "int x; C.F(ref x); class C { public static void F(ref int y) { y = 1; } }",
            "int x; C.F(out x, x); class C { public static void F(out int y, int n) { y = n; } }",
            "int[] x; x[0] = 1;",
            "int x; C.F(out args[x]); class C { public static void F(out string s) { s = null; } }",
            "int x; var a = new[] { x, x = 1 };",
            "int x; try { x = 1; } catch { x++; }",
            "int x; try { x = 1; } finally { x++; }",
            "int x; try { x = 1; } catch {} x++;",
            "int x; while (args.Length > 0) { x = 1; } x++;",
            "int x; while (true) { if (args.Length > 0) break; x = 1; break; } x++;",
            "int x; for (;; x++) { if (args.Length > 0) continue; x = 1; }",
            "bool b = args.Length > 0 && C.Try(out var x); x++; class C { public static bool Try(out int y) { y = 1; return true; } }",
            "if (args.Length > 0 || C.Try(out int x)) x++; class C { public static bool Try(out int y) { y = 1; return true; } }",
            "return; class C { static void F(out int x) { x += 2; } }",
            "return; class C { static void F(out int x) { G(ref x); } static void G(ref int y) {} }",
        ],
        Some("unassigned variable 'x'"),
    );
}

#[test]
fn all_normal_returns_require_out_assignments() {
    check(
        &[
            "return; class C { void F(out int x) {} }",
            "return; class C { void F(out int x, bool b) { if (b) return; x = 1; } }",
            "return; class C { int F(out int x, bool b) { if (b) { x = 1; return x; } return 0; } }",
            "return; class C { void F(out int x) { try { x = 1; } catch {} } }",
            "return; class C { void F(out int x, bool b) { try { return; } finally { if (b) x = 1; } } }",
            "return; class C { void F(out int x, bool b) { while (b) { x = 1; break; } } }",
        ],
        Some("out parameter 'x'"),
    );
}

#[test]
fn unreachable_edges_and_throwing_exits_need_no_assignments() {
    check(
        &[
            "return; class C { void F(out int x) { throw new System.Exception(); } }",
            "return; class C { void F(out int x) { try { return; } finally { throw new System.Exception(); } } }",
            "return; class C { void F(out int x, bool b) { if (b) x = 1; else throw new System.Exception(); } }",
            "return; class C { void F(out int x) { try { x = 1; } catch { throw; } } }",
            "int x; if (false && x == 0) x++;",
            "int x; if (args.Length > 0) x = 1; else return; x++;",
            "int x; for (;; x++) { try { continue; } finally { x = 1; } }",
            "int x; var a = new[] { x = 1, x };",
            "int x; var c = new C(out x) { Value = x }; class C { public int Value; public C(out int n) { n = 1; } }",
            "int x; if (!C.Try(out x)) return; x++; class C { public static bool Try(out int y) { y = 1; return true; } }",
        ],
        None,
    );
}
