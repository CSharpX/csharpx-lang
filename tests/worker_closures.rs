//! Exercise live worker captures against both compiler profiles and against
//! the scheduler with and without more than one available worker.
use std::{fs, process::Command};

fn run(program: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Job.csxx"), program).unwrap();
    for (release, workers) in [(false, "1"), (true, "4")] {
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Job.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_WORKERS", workers)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"),
            expected
        );
    }
}

#[test]
fn aliases_interlocked_strings_and_nested_async_workers() {
    run(
        include_str!("compatibility/match/shared_capture.csxx"),
        "7\nTrue\nfirst\0last\n5\n5\n41\n41\n42\n42\n7\n",
    );
}

#[test]
fn typed_local_delegates_generic_entry_and_shared_token_source() {
    run(
        include_str!("compatibility/match/worker_delegates.csxx"),
        "40\n42\n42\nTrue\n8\nhello\n20\n42\n42\n",
    );
}

#[test]
fn contended_captures_survive_suspend_cancel_adoption_and_detach() {
    run(include_str!("native/shared.csxx"), "shared\n");
}

#[test]
fn worker_returns_a_live_delegate_and_faults_do_not_roll_back_writes() {
    run(
        r#"using System;
using System.Threading;
using System.Threading.Tasks;

int x = 1;
var job = Task.Run(() => { Func<int> inc = () => ++x; return inc; });
var apply = await job;
Console.WriteLine(apply());
x = 40;
Console.WriteLine(apply());
var error = Task.Run(() => { x++; throw new Exception("fault"); });
try { await error; } catch (Exception ex) { Console.WriteLine(ex.Message); }
Console.WriteLine(x);
string text = null;
float f = 1.5f;
double d = 0.25;
Status status = Status.Pending;
var done = Task.Run(() => {
    text ??= "yes";
    d += f;
    status = Status.Done;
});
await done;
Console.WriteLine(text);
Console.WriteLine(d);
Console.WriteLine(status);
var source = new CancellationTokenSource();
var token = source.Token;
var task = Task.Run(async () => { await Task.Delay(5000, source.Token); });
source.Cancel();
try { await task; } catch (OperationCanceledException ex) { Console.WriteLine(token.IsCancellationRequested); }
enum Status : long { Pending, Done = 5000000000L }
"#,
        "2\n41\nfault\n42\nyes\n1.75\nDone\nTrue\n",
    );
}

#[test]
fn worker_locals_shadow_expired_names_and_keep_their_own_captures() {
    run(
        r#"using System;
using System.IO;
using System.Threading.Tasks;

using (var s = new MemoryStream()) { s.WriteByte(7); }
{ var counter = new MemoryStream(); counter.Close(); }
int seed = 39;
var worker = Task.Run(async () => {
    using var s = new MemoryStream();
    s.WriteByte(42);
    int counter = seed;
    Func<int> next = () => ++counter;
    if (next() != 40) return -1;
    await Task.Run(() => ++counter);
    s.Position = 0;
    return next() == s.ReadByte() ? counter : -2;
});
Console.WriteLine(await worker);
Console.WriteLine(await new Reader().Read());

class Reader {
    int index;
    public Task<int> Read() {
        return Task.Run(() => {
            int sum = 0;
            for (int index = 1; index <= 3; ++index) sum += index;
            foreach (int index in new int[] { 10, 20 }) sum += index;
            return sum;
        });
    }
}
"#,
        "42\n36\n",
    );
}

#[test]
fn sibling_blocks_have_independent_capture_write_and_launch_sites() {
    run(
        r#"using System;
using System.IO;
using System.Threading.Tasks;

{ var s = new MemoryStream(); s.Close(); } { int s = 42; Console.WriteLine(await Task.Run(() => s)); }
{ int.TryParse("7", out var value); Func<int> read = () => value; Console.WriteLine(read()); }
{
    int value = 40;
    Func<int> run = () => ++value;
    Console.WriteLine(await Task.Run(run));
    Console.WriteLine(value);
}
{
    var value = new MemoryStream();
    Func<long> run = () => value.Length;
    value.WriteByte(42);
    Console.WriteLine(run());
    run = () => -1L;
    Console.WriteLine(run());
    value.Close();
}
{
    int value = 19;
    Func<Task<int>> outer = () => {
        Func<int> run = () => ++value;
        return Task.Run(run);
    };
    Console.WriteLine(await outer());
    Console.WriteLine(value);
}
"#,
        "42\n7\n41\n41\n1\n-1\n20\n20\n",
    );
}

#[test]
fn local_delegates_keep_the_resource_reference_without_extending_its_scope() {
    run(
        r#"using System;
using System.IO;
using System.Threading.Tasks;

Func<bool> check;
{
    using var stream = new MemoryStream();
    check = () => stream.CanWrite;
    Func<Func<long>> bind = () => () => stream.Length;
    var length = bind();
    Action append = () => stream.WriteByte(222);
    append();
    await Task.Delay(1);
    append();
    Console.WriteLine(check());
    Console.WriteLine(length());
}
Console.WriteLine(check());
"#,
        "True\n2\nFalse\n",
    );
}

#[test]
fn local_capture_analysis_preserves_using_and_shadowing_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    for (body, diagnostic) in [
        (
            "using var s = new MemoryStream(); Action f = () => s = new MemoryStream();",
            "CSXX2010",
        ),
        (
            "using var s = new MemoryStream(); Action f = () => C.Replace(ref s); class C { public static void Replace(ref MemoryStream stream) {} }",
            "CSXX2010",
        ),
        (
            "Task.Run(() => { int x = 1; { int x = 2; } return x; });",
            "CSXX2002",
        ),
        (
            "using var s = new MemoryStream(); Func<long> read = () => s.Length; Task.Run(read);",
            "CSXX2027",
        ),
        (
            "{ int s = 42; } { var s = new MemoryStream(); Task.Run(() => s.Length); }",
            "CSXX2027",
        ),
        (
            "{ Func<int> f = () => 1; Task.Run(f); } { Func<int> f = () => 2; f = () => 3; Task.Run(f); }",
            "CSXX2027",
        ),
        (
            "int n = 42; { int.TryParse(\"1\", out var n); Func<int> f = () => n; }",
            "CSXX2002",
        ),
    ] {
        fs::write(
            dir.path().join("Job.csxx"),
            format!("using System; using System.IO; using System.Threading.Tasks; {body}"),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Job.csxx"])
            .output()
            .unwrap();
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && message.contains(diagnostic),
            "{body}: {message}"
        );
    }
}

#[test]
fn invalid_worker_inputs_have_a_specific_diagnostic() {
    let dir = tempfile::tempdir().unwrap();
    for code in [
        "int value = 1; Task.Run(static () => value);",
        "int n; Task.Run(() => n);",
        "Task.Run(() => await Task.Delay(1));",
        "Task.Run((int n) => n);",
        "var x = new Box(); Task.Run(() => x.Value); class Box { public int Value; }",
        "var x = new string[2]; Task.Run(() => x.Length);",
        "var a = new int[2]; Task.Run(() => a = new int[3]);",
        "var a = new int[2]; Task.Run(() => a.Length); a = null;",
        "using var s = new System.IO.MemoryStream(); Task.Run(() => s.Length);",
        "Task.Run(async () => { int[] x = new int[1]; await Task.Run(() => x = new int[2]); });",
        "class C { int n; Task<int> Run() => Task.Run(() => { { int n = 0; } return n; }); }",
        "class C { int Value; Task<int> Run() => Task.Run(() => Value); }",
        "class C { Task<C> Run() => Task.Run(() => this); }",
        "class C { Task<int> Run(ref int n) => Task.Run(() => n); }",
        "int n = 1; Interlocked.Increment(n);",
        "int n = 1; Interlocked.Read(ref n);",
        "double d = 0.0; Interlocked.Increment(ref d);",
        "Func<int> f = () => 1; f = () => 2; Task.Run(f);",
        "string s = null; Task.Run(() => s); C.Set(ref s); class C { public static void Set(ref string s) {} }",
        "C.Wrap(new C()); class C { public static Task<T> Wrap<T>(T x) => Task.Run(() => x); }",
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!(
                "using System;\nusing System.Threading;\nusing System.Threading.Tasks;\n{code}"
            ),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains("CSXX2027"),
            "{code}: {error}"
        );
    }
}

#[test]
fn immutable_inputs_skip_shared_allocations() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Job.csxx"),
        r#"using System.Threading.Tasks;
{ int offset = 0; ++offset; }
{
    int offset = 20;
    string input = "abcdefghijklmnopqrstuv";
    return await Task.Run(() => input.Length + offset);
}"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["emit-ir", "Job.csxx"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let ir = String::from_utf8(out.stdout).unwrap();
    assert!(ir.contains("call ptr @csxx_task_start("));
    assert!(!ir.contains("call ptr @csxx_shared_new("));
    assert!(!ir.contains("call ptr @csxx_shared_read_text("));
}
