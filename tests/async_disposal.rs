//! Check the native coroutine and exception paths with real suspension in
//! generated finally blocks, including a single-worker scheduler.
use std::{fs, process::Command};

fn run(source: &str, expected: &str) {
    run_with_limit(source, expected, None);
}

fn run_with_limit(source: &str, expected: &str, limit: Option<&str>) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Cleanup.csxx"), source).unwrap();
    for (release, workers) in [(false, "1"), (true, "4")] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_csxx"));
        if let Some(limit) = limit {
            command.env("CSXX_MAX_JOBS", limit);
        }
        let output = command
            .current_dir(dir.path())
            .args(["run", "Cleanup.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_WORKERS", workers)
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8(output.stdout)
                .unwrap()
                .replace("\r\n", "\n"),
            expected
        );
    }
}

#[test]
fn streams_implement_the_async_disposal_contract() {
    run(
        include_str!("compatibility/match/async_disposal.csxx"),
        "True\nFalse\nFalse\n42\nFalse\nTrue\nbody\nFalse\n",
    );
}

#[test]
fn file_disposal_flushes_even_when_the_only_job_slot_is_busy() {
    run_with_limit(
        r#"using System;
using System.IO;
using System.Threading.Tasks;

await Probe.Run();
Console.WriteLine(File.ReadAllBytes("early.bin")[0]);

static class Probe
{
    public static async Task Run()
    {
        // The current method holds the last slot. Ordinary work must still
        // reject admission, but stream cleanup must also close the file.
        var normal = File.Create("normal.bin");
        await using (normal)
        {
            normal.WriteByte(42);
            try { await normal.FlushAsync(); }
            catch (InvalidOperationException full) { Console.WriteLine("full"); }
        }
        Console.WriteLine(normal.CanWrite);
        Console.WriteLine(File.ReadAllBytes("normal.bin")[0]);

        var failed = File.Create("failed.bin");
        try
        {
            await using (failed)
            {
                failed.WriteByte(7);
                throw new Exception("body");
            }
        }
        catch (Exception error) { Console.WriteLine(error.Message); }
        Console.WriteLine(failed.CanWrite);
        Console.WriteLine(File.ReadAllBytes("failed.bin")[0]);

        await using var early = File.Create("early.bin");
        early.WriteByte(8);
        return;
    }
}"#,
        "full\nFalse\n42\nbody\nFalse\n7\n8\n",
        Some("1"),
    );
}

#[test]
fn returns_and_exceptions_remain_rooted_while_finally_suspends() {
    run(include_str!("native/async_disposal.csxx"), "saved exits\n");
}

#[test]
fn declarations_and_expressions_dispose_once_in_reverse_order() {
    run(
        r#"using System;
using System.Threading.Tasks;

await using var last = new Lease("last");
{
    await using IAsyncDisposable none = null;
    await using IAsyncDisposable outer = new Lease("outer");
    using var sync = new Lease("sync");
    await using (var inner = new Lease("inner"))
    {
        Func<string> read = () => inner.Label;
        await Task.Delay(1);
        Console.WriteLine(read());
    }
}
var original = new Lease("original");
await using (original) original = new Lease("replacement");
using (original) {}
await using (await Lease.Open()) Console.WriteLine("body");
for (int i = 0; i < 4; ++i)
{
    await using var resource = new Lease("loop" + i);
    if (i == 0) continue;
    break;
}
Console.WriteLine(await Lease.Early());
await Task.Run(async () => {
    await using var local = new Lease("worker");
    Console.WriteLine("worker body");
});
Console.WriteLine("done");

sealed class Lease : IDisposable, IAsyncDisposable
{
    public string Label { get; }
    public Lease(string label) { Label = label; }
    public void Dispose() { Console.WriteLine("close " + Label); }
    public Task DisposeAsync() => Finish(Label);
    static async Task Finish(string label)
    {
        await Task.Delay(1);
        Console.WriteLine("await " + label);
    }
    public static async Task<Lease> Open()
    {
        await Task.Delay(1);
        Console.WriteLine("open");
        return new Lease("expression");
    }
    public static async Task<string> Early()
    {
        await using var resource = new Lease("return");
        return "left " + resource.Label;
    }
}"#,
        concat!(
            "inner\nawait inner\nclose sync\nawait outer\nawait original\nclose replacement\n",
            "open\nbody\nawait expression\nawait loop0\nawait loop1\nawait return\n",
            "left return\nworker body\nawait worker\ndone\nawait last\n",
        ),
    );
}

#[test]
fn faults_and_cancellation_unwind_acquired_resources_and_restore_pending_exceptions() {
    run(
        r#"using System;
using System.Threading;
using System.Threading.Tasks;

var original = new Exception("original");
try {
    await using var outer = new Lease("outer");
    await using var inner = new Lease("inner");
    try { throw original; }
    finally {
        await Task.Delay(1);
        try { throw new Exception("nested"); }
        catch (Exception caught) { await Task.Delay(1); Console.WriteLine(caught.Message); }
    }
}
catch (Exception error) {
    Console.WriteLine(error == original);
    Console.WriteLine(error.Message);
}
try {
    await using var outer = new Lease("remaining");
    await using var inner = new Lease("fault");
    throw new Exception("body");
}
catch (Exception error) { Console.WriteLine(error.Message); }

var source = new CancellationTokenSource();
try {
    await using var resource = new Lease("body canceled");
    source.Cancel();
    await Task.Delay(10, source.Token);
}
catch (OperationCanceledException error) { Console.WriteLine("canceled"); }
try {
    await using var cancel = new Lease("cancel");
    throw new Exception("overridden");
}
catch (OperationCanceledException error) { Console.WriteLine("cleanup canceled"); }

try {
    await using var outer = new Lease("acquired");
    await using var failed = await Lease.Acquire();
}
catch (Exception error) { Console.WriteLine(error.Message); }

try {
    await using (new Lease("sync")) {}
}
catch (Exception error) { Console.WriteLine(error.Message); }
try {
    await using (new Lease("null")) {}
}
catch (NullReferenceException error) { Console.WriteLine("null task"); }

sealed class Lease : IAsyncDisposable
{
    string label;
    public Lease(string name)
    {
        if (name == "init") throw new Exception("initialization failed");
        label = name;
    }
    public static async Task<Lease> Acquire()
    {
        await Task.Delay(1);
        return new Lease("init");
    }
    public Task DisposeAsync()
    {
        if (label == "sync") throw new Exception("sync fault");
        if (label == "null") return null;
        return Finish(label);
    }
    static async Task Finish(string label)
    {
        await Task.Delay(1);
        if (label == "fault") throw new Exception("cleanup fault");
        if (label == "cancel") throw new OperationCanceledException();
        Console.WriteLine(label);
    }
}"#,
        concat!(
            "nested\ninner\nouter\nTrue\noriginal\nremaining\ncleanup fault\n",
            "body canceled\ncanceled\ncleanup canceled\nacquired\ninitialization failed\n",
            "sync fault\nnull task\n",
        ),
    );
}

#[test]
fn require_an_async_context_and_a_read_only_reference_implementing_the_contract() {
    let dir = tempfile::tempdir().unwrap();
    let resource =
        "class Lease : IAsyncDisposable { public Task DisposeAsync() => Task.Delay(1); }";
    for (body, message) in [
        (
            "await using var r = 1;",
            "implementing System.IAsyncDisposable",
        ),
        (
            "await using var r = new Sync(); class Sync : IDisposable { public void Dispose() {} }",
            "implementing System.IAsyncDisposable",
        ),
        (
            "using var r = new Lease();",
            "implementing System.IDisposable",
        ),
        (
            "await using var r = new Pattern(); class Pattern { public Task DisposeAsync() => Task.Delay(1); }",
            "implementing System.IAsyncDisposable",
        ),
        (
            "class C { static void Main() { await using var r = new Lease(); } }",
            "await using requires an async method",
        ),
        (
            "await using var r = new Lease(); r = new Lease();",
            "CSXX2010",
        ),
        (
            "await using var r = new Lease(); Action f = () => r = new Lease();",
            "CSXX2010",
        ),
        (
            "await using var r = new Lease(); C.Clear(ref r); class C { public static void Clear(ref Lease resource) {} }",
            "CSXX2010",
        ),
        (
            "await using var r = new Lease(); Task.Run(() => r.DisposeAsync());",
            "cannot capture 'r'",
        ),
        (
            "Task.Run(() => { await using var r = new Lease(); });",
            "use an async lambda",
        ),
        (
            "await using var r = new Bad(); class Bad : IAsyncDisposable { public Task<int> DisposeAsync() => Task.Run(() => 1); }",
            "CSXX2018",
        ),
        (
            "await using var r = new Bad(); class Bad : IAsyncDisposable { public int State; public async Task DisposeAsync() { await Task.Delay(1); } }",
            "instance async receiver 'Bad' must not contain mutable or non-transferable fields",
        ),
        ("await using Lease r;", "using requires an initializer"),
        (
            "await using Lease a = new Lease(), b = new Lease();",
            "one local at a time",
        ),
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!("using System; using System.Threading.Tasks; {body} {resource}"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && error.contains(message),
            "{body}: {error}"
        );
    }
}
