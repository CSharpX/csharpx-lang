//! Raw pointer updates must keep short-lived storage inside its lexical scope.
use std::{fs, process::Command};

#[test]
fn native_scalar_pointers_alias_local_storage() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Ptr.csxx"),
        r#"using System;
int x = 40;
unsafe {
    int* p = &x;
    int* second = &x;
    *p += 1;
    Console.WriteLine((*second)++);
    double y = 1.25;
    double* value = &y;
    *value *= 2;
    Console.WriteLine(y);
    bool ok = false;
    bool* flag = &ok;
    *flag = true;
    Console.WriteLine(ok);
}
Console.WriteLine(x);"#,
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Ptr.csxx"])
            .args(profile)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, b"41\n2.5\nTrue\n42\n");
    }
}

#[test]
fn typed_pointer_locals_join_assignments_without_an_implicit_null() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Choose.csxx"),
        r#"using System;
unsafe {
    int a = 3;
    int b = 7;
    int* p;
    if (args.Length == 0) p = &a;
    else p = &b;
    *p += 5;
    int* q;
    try { q = p; }
    catch (Exception) { q = &b; }
    Console.WriteLine(*q);
    Console.WriteLine(a + b);
}"#,
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Choose.csxx"])
            .args(profile)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"8\n15\n");
    }
    for (source, diagnostic) in [
        ("int* p;", "CSXX1003"),
        ("unsafe { string* p; }", "CSXX1002"),
        (
            "unsafe { Box* p; } struct Box { public string text; }",
            "CSXX2015",
        ),
        ("unsafe { var p; }", "CSXX1002"),
        ("unsafe { int* p; *p = 1; }", "CSXX2021"),
        ("unsafe { int* p; p[1] = 1; }", "CSXX2021"),
        ("unsafe { int* p; p++; }", "CSXX2021"),
        ("unsafe { int* p; int* q = p; }", "CSXX2021"),
        (
            "unsafe { int* p; if (args.Length > 0) p = null; int x = *p; }",
            "CSXX2021",
        ),
    ] {
        fs::write(dir.path().join("Bad.csxx"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert!(
            !output.status.success()
                && String::from_utf8_lossy(&output.stderr).contains(diagnostic),
            "{source}: {output:?}"
        );
    }
}

#[test]
fn bad_pointer_types_and_escaping_addresses_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        "int x = 0; int* p = &x;",
        "int x = 0; int y = *(&x);",
        "unsafe { int x = 0; double* p = &x; }",
        "unsafe { int x = 0; var p = &x; }",
        "unsafe { int x = 0; int* p = &x; { int y = 1; p = &y; } }",
        "unsafe { int* p; { int y = 1; p = &y; } int x = *p; }",
        "static unsafe class P { public static int* Bad() { int* p; int a = 4; p = &a; return p; } }",
        "unsafe { int[] a = { 1 }; int* p = &a[0]; }",
        "unsafe { int x = 0; var a = new[] { &x }; }",
        "unsafe { string s = null; string* p = &s; }",
        "unsafe { int* p = null; p *= 2; }",
        "unsafe { int* p = null; p += 1.25; }",
        "unsafe { int* p = null; long* q = null; long d = p - q; }",
        "unsafe { void* p = null; p++; }",
        "unsafe { void* p = null; long d = p - p; }",
        "unsafe { int* p = null; { int* q = stackalloc int[2]; p = q + 1; } }",
        "unsafe { int* p = null; { int y = 4; nint a = (nint)(&y); p = (int*)a; } }",
        "static unsafe class P { public static int* Bad(int* q) { int x = 4; q = &x; return q; } }",
        "static unsafe class P { public static byte* Bad() { int x = 0; return (byte*)(&x); } }",
        "static unsafe class P { public static int* Bad() { int* p = null; int a = 4; return p = &a; } }",
        "static unsafe class P { public static int* Bad(bool first) { int x = 4; return first ? null : &x; } }",
        "static unsafe class P { public static int* Bad(int n) { int* p = null; int* q = null; int a = 0; while (n-- > 0) { if (n == 0) return p; p = q; q = &a; } return null; } }",
        "unsafe { foreach (int x in new[] { 1 }) { int* p = &x; } }",
        "unsafe { int x = 1; return &x; }",
    ] {
        fs::write(dir.path().join("Ptr.csxx"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Ptr.csxx"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{source}: {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("error CSXX"),
            "{source}: {result:?}"
        );
    }
}
