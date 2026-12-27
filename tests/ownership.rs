//! Ownership is observable across failures, GC modes and optimization levels.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::tempdir;

fn compile(dir: &Path, name: &str, profile: &str, release: bool) -> PathBuf {
    let source = dir.join(format!("{name}.csxx"));
    fs::copy(format!("tests/native/{name}.csxx"), &source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .arg("build")
        .arg(source)
        .args(["--print-path", "--memory-profile", profile])
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{name}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}

fn check(out: Output, expected: &str) {
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).replace('\r', ""),
        expected
    );
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn moved_owners_cancellation_cleanups_and_reference_payloads() {
    let dir = tempdir().unwrap();
    for (name, profile, expected) in [
        ("ownership", "Hybrid", "28:20:48:48\n"),
        ("immutable_graph", "Managed", "copied\n"),
    ] {
        for release in [false, true] {
            let binary = compile(dir.path(), name, profile, release);
            for workers in ["1", "4"] {
                for stress in ["0", "1"] {
                    let out = Command::new(&binary)
                        .env("CSXX_WORKERS", workers)
                        .env("CSXX_GC_STRESS", stress)
                        .env("CSXX_GC_STATS", "0")
                        .output()
                        .unwrap();
                    check(out, expected);
                }
            }
        }
    }
}

#[test]
fn synchronous_value_tasks_do_not_allocate_per_call() {
    let dir = tempdir().unwrap();
    for release in [false, true] {
        let binary = compile(dir.path(), "value_task_allocations", "Managed", release);
        let allocations = [1, 10000].map(|n| {
            let report = dir.path().join(format!("summary-{release}-{n}.json"));
            let out = Command::new(&binary)
                .arg(n.to_string())
                .env("CSXX_GC_PROFILE_MODE", "summary")
                .env("CSXX_GC_PROFILE", &report)
                .env("CSXX_GC_STATS", "0")
                .output()
                .unwrap();
            check(out, &format!("{}\n", n * (n + 1) / 2));
            let data: serde_json::Value =
                serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
            data["totals"]["alloc_count"].as_u64().unwrap()
        });
        assert!(allocations[0] > 0, "expected a measured process");
        assert_eq!(
            allocations[0], allocations[1],
            "per-call managed allocation in inline path"
        );
    }
}

#[test]
fn one_iteration_do_loops_and_generated_cleanup_do_not_double_dispose() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("Program.csxx");
    fs::write(
        &source,
        r#"using System;
using System.Buffers;
var a = NativeArena.Create();
do { a.Dispose(); } while (false);
using var b = NativeArena.Create();
try { using var c = b.Move(); c.Reset(); }
finally { Console.WriteLine(42); }
"#,
    )
    .unwrap();
    for profile in ["Debug", "Release"] {
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .args(["run", "--configuration", profile])
            .arg(&source)
            .output()
            .unwrap();
        check(out, "42\n");
    }
}

#[test]
fn explicit_faults_and_expired_native_borrows_are_checked() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("Program.csxx");
    let header = "using System; using System.Buffers; using System.Threading.Channels; using System.Threading.Tasks; using System.Collections.Immutable;\n";
    for (code, body) in [
        (
            "CSXX2034",
            r#"var a = NativeArena.Create(); throw new Exception("stop");"#,
        ),
        (
            "CSXX2034",
            r#"var a = NativeArena.Create(); try { return; } finally { throw new Exception("stop"); }"#,
        ),
        (
            "CSXX2035",
            r#"var a = NativeArena.Create(); try { using var b = a.Move(); throw new Exception("stop"); } catch (Exception) { a.Reset(); a.Dispose(); }"#,
        ),
        (
            "CSXX2035",
            "using var a = NativeArena.Create(); a.Dispose();",
        ),
        (
            "CSXX2035",
            "using var a = NativeArena.Create(); try { a.Reset(); } finally { a.Dispose(); }",
        ),
        (
            "CSXX2035",
            "using var a = NativeArena.Create(); try { a.Reset(); } finally { (a).Dispose(); }",
        ),
        (
            "CSXX2035",
            r#"var a=NativeArena.Create(); try { using var b=a.Move(); int x=int.Parse("x"); return; } catch (Exception) { a.Reset(); a.Dispose(); }"#,
        ),
        (
            "CSXX2028",
            r#"using var a=NativeArena.Create(); var s=a.AllocSpan<int>(2); try { a.Reset(); int x=int.Parse("x"); return; } catch (Exception) { Console.WriteLine(s.Length); }"#,
        ),
        (
            "CSXX2028",
            r#"using var a=NativeArena.Create(); var s=a.AllocSpan<int>(2); try { a.Reset(); int x=int.Parse("x"); s=a.AllocSpan<int>(2); } catch (Exception) { Console.WriteLine(s.Length); }"#,
        ),
        (
            "CSXX2028",
            r#"using var a=NativeArena.Create(); var s=a.AllocSpan<int>(1); try { a.Reset(); int i=int.Parse("x"); s=a.AllocSpan<int>(1); } finally { Console.WriteLine(s.Length); }"#,
        ),
        (
            "CSXX2035",
            r#"class P { static void Pass(NativeArena value) { using var x=value; throw new Exception("bad"); } static void Main(){ using var a=NativeArena.Create(); try { Pass(a.Move()); return; } catch(Exception){ a.Reset(); } } }"#,
        ),
        (
            "CSXX2028",
            "var q=Channel.CreateBounded<NativeBuffer<int>>(1); using var a=NativeBuffer<int>.Allocate(1); var s=a.AsSpan(); q.Writer.TryWrite(a); Console.WriteLine(s.Length);",
        ),
        (
            "CSXX2028",
            "var q=new System.Collections.Concurrent.ConcurrentQueue<NativeBuffer<int>>(); using var a=NativeBuffer<int>.Allocate(1); var s=a.AsSpan(); var alias=a; q.Enqueue(alias); Console.WriteLine(s.Length);",
        ),
        (
            "CSXX2028",
            "class P {static int Release(NativeBuffer<int> buf){using var b=buf;return b[0];}static void Main(){using var a=NativeBuffer<int>.Allocate(1);var s=a.AsSpan();var alias=a;var t=Task.Run(()=>Release(alias));int i=t.Result;Console.WriteLine(s.Length);}}",
        ),
        (
            "CSXX2028",
            "using var a=NativeBuffer<int>.Allocate(1);var s=a.AsSpan();var t=Task.FromResult(a);using var b=t.Result;Console.WriteLine(s.Length);",
        ),
        (
            "CSXX2024",
            "using var a=NativeBuffer<int>.Allocate(1);var x=ValueTask.FromResult(a.Move());using var first=await x;",
        ),
        (
            "CSXX2024",
            "using var a=NativeArena.Create();var x=ValueTask.FromResult(a.Move());using var first=await x;",
        ),
        (
            "CSXX2028",
            "using var a = NativeArena.Create(); var s = a.AllocSpan<int>(2); using var b = a.Move(); Console.WriteLine(s.Length);",
        ),
        (
            "CSXX2028",
            "using var a = NativeArena.Create(); var s = a.AllocSpan<int>(2); var t = s.Slice(1); a.Reset(); Console.WriteLine(t.Length);",
        ),
        (
            "CSXX2028",
            "var buf = NativeBuffer<int>.Allocate(1); var alias = buf; var s = alias.AsSpan(); buf.Dispose(); Console.WriteLine(s.Length);",
        ),
        (
            "CSXX2028",
            "using var a = NativeArena.Create(); var s=a.AllocSpan<int>(1); for (int i=0;i<2;i++){Console.WriteLine(s.Length); a.Reset();}",
        ),
        (
            "CSXX2028",
            "class P { public static Span<int> View() { using var a = NativeArena.Create(); return a.AllocSpan<int>(1); } static void Main() {} }",
        ),
        (
            "CSXX2028",
            "class P { static void Check(bool b) { using var a = NativeArena.Create(); var s = a.AllocSpan<int>(2); if (b) a.Reset(); Console.WriteLine(s.Length); } static void Main() { Check(false); } }",
        ),
        (
            "CSXX2035",
            "var c = Channel.CreateBounded<NativeBuffer<int>>(1); c.Reader.TryPeek(out NativeBuffer<int> buffer);",
        ),
        (
            "CSXX2035",
            "var c = Channel.CreateBounded<NativeArena>(1); var group = Task.WhenAll(c.Reader.ReadAsync(),c.Reader.ReadAsync());",
        ),
        (
            "CSXX2027",
            "var c = Channel.CreateBounded<ImmutableArray<NativeArena>>(1);",
        ),
    ] {
        fs::write(&source, format!("{header}{body}\n")).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("check")
            .arg(&source)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && stderr.contains(code) && !stderr.contains("panicked"),
            "{body}: expected {code}, got {out:?}"
        );
    }
}
