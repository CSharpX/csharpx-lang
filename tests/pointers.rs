//! The preview supports non-escaping addresses of mutable scalar locals only.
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
        "unsafe { int* p = null; }",
        "unsafe { int x = 1; int* p = &x; p++; }",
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
