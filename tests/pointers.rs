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
fn bad_pointer_types_and_escaping_addresses_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        "int x = 0; int* p = &x;",
        "int x = 0; int y = *(&x);",
        "unsafe { int x = 0; double* p = &x; }",
        "unsafe { int x = 0; var p = &x; }",
        "unsafe { int x = 0; int* p = &x; { int y = 1; p = &y; } }",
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
