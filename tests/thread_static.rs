use std::{fs, process::Command};

#[test]
fn thread_state_is_local_and_rebuilding_changes_the_storage_class() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"using System;
using System.Threading;
using System.Threading.Tasks;
Slot.value = 41;
Console.WriteLine(Slot.initial);
Console.WriteLine(await Task.Run(() => Slot.Work()));
Console.WriteLine(Slot.value);
Console.WriteLine(Slot.shared);
static class Slot {
    [ThreadStatic] public static int value;
    [System.ThreadStaticAttribute()] public static int initial = 23;
    public static int shared;
    public static int Work() {
        shared = initial + 10;
        return Interlocked.Increment(ref value);
    }
}"#;
    for (local, release) in [(true, false), (true, true), (false, true), (true, true)] {
        let code = if local {
            source.to_string()
        } else {
            source.replace("[ThreadStatic]", "")
        };
        fs::write(dir.path().join("Test.csxx"), code).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .env("CSXX_WORKERS", "2")
            .args(["run", "Test.csxx"])
            .args(release.then_some("--release"))
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let actual = String::from_utf8_lossy(&result.stdout).replace("\r\n", "\n");
        let expected = if local {
            "23\n1\n41\n10\n"
        } else {
            "23\n42\n42\n10\n"
        };
        assert_eq!(actual, expected);
        if release {
            let ir = fs::read_to_string(dir.path().join("obj/Release/Test.ll")).unwrap();
            assert_eq!(
                ir.matches("internal thread_local global i32").count(),
                if local { 2 } else { 1 }
            );
            assert!(ir.contains("call ptr @llvm.threadlocal.address.p0"));
        }
    }
}

#[test]
fn invalid_thread_attributes_and_gc_roots_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    for (field, diagnostic) in [
        ("[System.ThreadStatic] int n;", "non-const static field"),
        (
            "[System.ThreadStatic] const int n = 1;",
            "non-const static field",
        ),
        (
            "[System.ThreadStatic(1)] static int n;",
            "takes no arguments",
        ),
        (
            "[System.ThreadStatic, System.ThreadStatic] static int n;",
            "cannot be repeated",
        ),
        ("[ThreadStatic] static int n;", "requires 'using System;'"),
        ("[System.ThreadStatic] static Slot n;", "CSXX2027"),
        ("[System.ThreadStatic] static int[] n;", "CSXX2027"),
        (
            "[System.ThreadStatic, System.Runtime.InteropServices.LinkerSection(\"data\")] static int n;",
            "without [LinkerSection]",
        ),
    ] {
        let code = format!("System.Console.WriteLine(1); class Slot {{ {field} }}");
        fs::write(dir.path().join("Test.csxx"), code).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Test.csxx"])
            .output()
            .unwrap();
        assert!(!result.status.success(), "{field}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(diagnostic),
            "{field} {result:?}"
        );
    }
}
