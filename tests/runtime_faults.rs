//! Exercise both generated LLVM checks and the native pending-exception ABI.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

fn verify(source: &str, expected: &str, workers: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Fault.csxx"), source).unwrap();
    fs::write(dir.path().join("invalid.txt"), b"a\xffb").unwrap();
    for profile in ["Debug", "Release"] {
        let built = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["build", "Fault.csxx"])
            .args((profile == "Release").then_some("--release"))
            .output()
            .unwrap();
        assert!(built.status.success(), "{built:?}");
        let app = dir.path().join(format!("bin/{profile}/Fault{EXE_SUFFIX}"));
        for workers in workers {
            let result = Command::new(&app)
                .current_dir(dir.path())
                .env("CSXX_WORKERS", workers)
                .env("CSXX_GC_STRESS", "1")
                .env_remove("CSXX_GC_STATS")
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert_eq!(
                String::from_utf8_lossy(&result.stdout),
                expected,
                "{result:?}"
            );
            assert!(result.stderr.is_empty(), "{result:?}");
        }
    }
}

#[test]
fn recover_native_faults_from_helpers_and_keep_evaluating() {
    verify(
        r#"using System;
using System.IO;
using System.Collections.Generic;
int count = 0;
int z = 0;
int neg = -1;
int min = -2147483648;
try { z %= z; } catch (DivideByZeroException e) { count++; }
try { min /= neg; } catch (OverflowException e) { count++; }
try { Math.Abs(min); } catch (ArithmeticException e) { count++; }
try { throw null; } catch (NullReferenceException e) { count++; }
try { var a = new int[neg]; } catch (OverflowException e) { count++; }
var m = new int[2, 3];
try { m.GetLength(2); } catch (IndexOutOfRangeException e) { count++; }
try { m[0,3] = 12; } catch (IndexOutOfRangeException e) { count++; }
try { var x = m[-1,2]; } catch (IndexOutOfRangeException e) { count++; }
int[] vector = null;
try { var x = vector.Length; } catch (NullReferenceException e) { count++; }
try { vector[0] = 1; } catch (NullReferenceException e) { count++; }
Box box = null;
try { box.Value = 1; } catch (NullReferenceException e) { count++; }
try { box.Load(); } catch (NullReferenceException e) { count++; }
Console.WriteLine(count);
string text = null;
try { text.Trim(); } catch (NullReferenceException e) { count++; }
try { "abc".Contains(text); } catch (ArgumentNullException e) { count++; }
try { "abc".Replace("", "x"); } catch (ArgumentException e) { count++; }
try { "🚀".Substring(1); } catch (ArgumentOutOfRangeException e) { count++; }
try { int.Parse(text); } catch (ArgumentNullException e) { count++; }
try { double.Parse("1x"); } catch (FormatException e) { count++; }
Console.WriteLine(count);
var map = new Dictionary<string, int>();
map.Add("x", 42);
try { map.Add("x", 7); } catch (ArgumentException e) { count++; }
try { map.ContainsKey(text); } catch (ArgumentNullException e) { count++; }
try { var v = map["other"]; } catch (KeyNotFoundException e) { count++; }
if (map["x"] != 42) return 1;
var values = new List<int>();
try { values[1] = 99; } catch (ArgumentOutOfRangeException e) { count++; }
values.Add(7);
try { foreach (int n in values) values.Add(n); }
catch (InvalidOperationException e) { count++; }
Console.WriteLine(count);
try { File.ReadAllText("missing.txt"); } catch (FileNotFoundException e) { count++; }
try { File.ReadAllText("invalid.txt"); } catch (IOException e) { count++; }
try { File.WriteAllText("bad\0path", "x"); } catch (ArgumentException e) { count++; }
try { File.AppendAllText(text, "x"); } catch (ArgumentNullException e) { count++; }
File.WriteAllText("valid.txt", "ok");
Console.WriteLine(count);
Console.WriteLine(File.ReadAllText("valid.txt"));
return 0;
class Box { public int Value; public int Load() => Value; }
"#,
        "12\n18\n23\n27\nok\n",
        &["1"],
    );
}

#[test]
fn preserve_faults_during_suspension_and_nested_cleanup() {
    verify(
        include_str!("native/faults.csxx"),
        "recovered\n",
        &["1", "4"],
    );
}

#[test]
fn worker_faults_do_not_terminate_siblings_or_poison_reused_workers() {
    verify(
        r#"using System;
using System.Threading;
using System.Threading.Tasks;
Task<int> empty = null;
try { await empty; } catch (NullReferenceException e) { Console.WriteLine("null"); }
try { Thread.Sleep(-2); } catch (ArgumentOutOfRangeException e) { Console.WriteLine("sleep"); }
try { await Task.Delay(-2); } catch (ArgumentOutOfRangeException e) { Console.WriteLine("timer"); }
var abandoned = Task.Run(() => int.Parse("bad"));
while (!abandoned.IsCompleted) Thread.Sleep(1);
Console.WriteLine(await Task.Run(() => int.Parse("42")));
"#,
        "null\nsleep\ntimer\n42\n",
        &["1", "4"],
    );
}

#[test]
fn unhandled_implicit_fault_runs_finally_before_exiting() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Fatal.csxx"),
        r#"using System;
try { Console.WriteLine(Work.Bad(0)); }
finally { Console.WriteLine("cleanup"); }
static class Work { public static int Bad(int divisor) => 8 / divisor; }
"#,
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["run", "Fatal.csxx", "--release"])
        .env_remove("CSXX_GC_STATS")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(result.stdout, b"cleanup\n");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("CSharpX runtime error: division by zero"),
        "{result:?}"
    );
}
