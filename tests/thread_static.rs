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
        ("static Slot n;", "CSXX2027"),
        ("static int[] n;", "CSXX2027"),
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

#[test]
fn managed_roots_cover_reference_fields_cycles_and_tasks() {
    managed_both(
        include_str!("compatibility/match/managed_tls.csxx"),
        "boot3/node101/key101/410/19\n/node5/key5/26/19\nboot3/node101/key101/410/19\nTrue\n",
        "2",
    );
}

fn managed_both(source: &str, expected: &str, workers: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Test.csxx"), source).unwrap();
    for release in [false, true] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Test.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_GC_STATS", "1")
            .env("CSXX_WORKERS", workers)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let actual = String::from_utf8_lossy(&result.stdout).replace("\r\n", "\n");
        assert_eq!(actual, expected);
        let stderr = String::from_utf8_lossy(&result.stderr);
        let collections: usize = stderr
            .split("collections=")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(collections > 100, "{stderr}");
    }
}

#[test]
fn borrowed_workers_restore_managed_slots_and_release_them_before_result_transfer() {
    managed_both(
        r#"using System;
using System.Threading.Tasks;

Worker.Data = new int[] { 91 };
var failed = Task.Run(() => Worker.Fail());
try { await failed; }
catch (Exception ex) { Console.WriteLine(ex.Message); }
int total = 0;
for (int i = 0; i < 24; i++) {
    var result = await Worker.Step(i);
    Worker.Churn();
    total += result[0] + result[1];
}
Console.WriteLine(total);
Console.WriteLine(Worker.Data[0]);

class Worker {
    [ThreadStatic] public static int[] Data;
    [ThreadStatic] static string marker;
    static void Begin(int n) {
        if (Data != null || marker != null) throw new Exception("foreign heap");
        Data = new int[] { n, n + 1 };
        marker = "value" + n;
    }
    public static void Fail() {
        Begin(73);
        throw new Exception(marker);
    }
    public static void Churn() {
        for (int j = 0; j < 60; j++) {
            int[] a = new int[16];
            a[15] = j;
            if (a[15] < 0) throw new Exception("bad");
        }
    }
    static int Nested() {
        Begin(42);
        return Data[0];
    }
    public static async Task<int[]> Step(int i) {
        Begin(i);
        int a = Task.Run(Nested).Result;
        await Task.Delay(1);
        Churn();
        if (a != 42 || marker != "value" + i) throw new Exception("lost");
        return Data;
    }
}"#,
        "value73\n576\n91\n",
        // A resumed task can be on a different physical thread with two workers.
        "1",
    );
}
