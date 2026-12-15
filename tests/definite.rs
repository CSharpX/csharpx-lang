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
