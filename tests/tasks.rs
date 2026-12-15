//! Exercise native task entry wrappers, isolated heaps and typed joins.
use std::{fs, process::Command};

fn run_profiles(src: &str, expected: &str, code: i32) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Job.csxx"), src).unwrap();
    for release in [None, Some("--release")] {
        let run = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Job.csxx"])
            .args(release)
            .args(["--", "copied"])
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(code), "{release:?}: {stderr}");
        assert_eq!(String::from_utf8_lossy(&run.stdout), expected, "{stderr}");
        assert!(!stderr.contains("invalid debug info"), "{stderr}");
        if code == 1 {
            assert!(
                stderr.contains("Unhandled exception: worker failed"),
                "{stderr}"
            );
        }
    }
}

#[test]
fn worker_signatures_and_async_main() {
    run_profiles(
        r#"using System;
using System.Threading;
using System.Threading.Tasks;
class Program {
    static async Task<int> Main(string[] args) {
        Task<string> text = Echo(args[0] + "\0\U0001F680", null, true, -4, 5000000000L, 1.25f, -3.5);
        Task delay = Pause();
        var a = Task.Run(Negative);
        var b = Task.Run(NoValue);
        var c = Scale(0.5f);
        var d = Scale(1.25);
        string result = await text;
        Console.WriteLine(result);
        delay.Wait();
        Console.WriteLine(delay.IsCompleted);
        Console.WriteLine((await a) + 1L);
        await b;
        Console.WriteLine(await c);
        Console.WriteLine(d.Result);
        Console.WriteLine(await Truth());
        return await Status();
    }
    static async Task Pause() => await Task.Delay(2);
    static void NoValue() { Thread.Sleep(1); }
    static long Negative() => -5000000000L;
    static async Task<float> Scale(float a) => a * 3.0f;
    static async Task<double> Scale(double a) => a * 2.0;
    static async Task<bool> Truth() => true;
    static async Task<int> Status() => -1 + 8;
    static async Task<string> Echo(string s, string n, bool flag, int i, long l, float f, double d) {
        if (flag && i == -4 && l == 5000000000L && f == 1.25f && d == -3.5 && n == null) return s;
        return "bad packet";
    }
}
"#,
        "copied\0\u{1f680}\nTrue\n-4999999999\n1.5\n2.5\nTrue\n",
        7,
    );
}

#[test]
fn joined_graphs_and_cached_exceptions_survive_collection() {
    run_profiles(
        r#"using System;
using System.Threading.Tasks;
using System.Text.Json;
Task<Box>[] jobs = new Task<Box>[8];
for (int i = 0; i < jobs.Length; i++) {
    string input = "{\"data\":[\"row\"," + i + "]}";
    jobs[i] = Worker.Read(input);
    input = "overwritten";
}
var failure = Worker.Read("invalid");
var values = Task.Run(Worker.Values);
var link = new Link();
link.Job = Worker.Read("{\"data\":[\"link\",42]}");
JsonException saved = null;
try {
    failure.Wait();
} catch (JsonException ex) {
    saved = ex;
} finally {
    Console.WriteLine("cleanup");
}
int sum = 0;
for (int i = jobs.Length - 1; i >= 0; i--) {
    var box = await jobs[i];
    box.Values[0] = "cached";
    Worker.Churn();
    if (box != jobs[i].Result || box.Next != box || box.Values[0] != "cached") return 1;
    if (box.Data[0].GetString() != "row") return 2;
    sum += box.Data[1].GetInt32();
}
Console.WriteLine(sum);
Console.WriteLine((await link.Job).Data[1].GetInt32());
Console.WriteLine((await values)[1]);
try {
    await failure;
    return 3;
} catch (JsonException ex) {
    Console.WriteLine(ex == saved && ex.Message.Length > 0 && failure.IsCompleted);
}
for (int i = 0; i < 12; i++) {
    Worker.Read("{\"data\":[]}");
}
return 0;

class Box {
    public Box Next;
    public JsonElement Data;
    public string[] Values;
}
class Link { public Task<Box> Job; }
static class Worker {
    public static void Churn() {
        for (int j = 0; j < 25; j++) {
            var garbage = new string[] { "discard " + j };
        }
    }
    public static string[] Values() => new string[] { "a", "value" + 7 };
    public static async Task<Box> Read(string input) {
        Churn();
        JsonElement data = JsonDocument.Parse(input).RootElement["data"];
        var result = new Box();
        result.Next = result;
        result.Data = data;
        result.Values = await Task.Run(Values);
        Churn();
        return result;
    }
}
"#,
        "cleanup\n28\n42\nvalue7\nTrue\n",
        0,
    );
}

#[test]
fn blocking_wait_propagates_uncaught_worker_exception() {
    run_profiles(
        r#"using System;
using System.Threading.Tasks;
try {
    await Task.Run(Worker.Fail);
} finally {
    Console.WriteLine("leaving");
}
class Worker {
    public static int Fail() { throw new Exception("worker failed"); }
}
"#,
        "leaving\n",
        1,
    );
}

#[test]
fn literal_and_static_call_lambdas_dispatch_on_workers() {
    run_profiles(
        r#"using System;
using System.Threading.Tasks;
Console.WriteLine(await Task.Run(() => 42));
Console.WriteLine(await Task.Run(static () => -5000000000L));
Console.WriteLine(await Task.Run(() => true));
Console.WriteLine(await Task.Run(() => -1.25f));
Console.WriteLine(await Task.Run(() => 2.5));
var text = Task.Run(() => "copied\0\U0001F680");
var a = Task.Run(() => Worker.Compute(-12));
var b = System.Threading.Tasks.Task.Run(() => Worker.Compute(+17L));
var c = Task.Run(static () => Worker.Describe("x", null, false, -0.5f, 3));
await Task.Run(() => Worker.NoValue());
for (int i = 0; i < 100; i++) { var garbage = new int[64]; }
Console.WriteLine(await text);
Console.WriteLine(await a);
Console.WriteLine(await b);
Console.WriteLine(await c);
// An eager invocation would throw before the try block.
var fault = Task.Run(() => Worker.Fail("deferred"));
try { await fault; return 1; }
catch (Exception ex) { Console.WriteLine(ex.Message); }
return 0;
static class Worker {
    public static int Compute(int x) => x + 1;
    public static long Compute(long x) => x + 100L;
    public static string Describe(string label, string extra, bool flag, float x, double y) {
        if (extra == null && !flag && x == -0.5f && y == 3.0) return label;
        return "unexpected";
    }
    public static void NoValue() {}
    public static int Fail(string message) { throw new Exception(message); }
}
"#,
        "42\n-5000000000\nTrue\n-1.25\n2.5\ncopied\0\u{1f680}\n-11\n117\nx\ndeferred\n",
        0,
    );
}

#[test]
fn invalid_task_programs_are_rejected_before_codegen() {
    let dir = tempfile::tempdir().unwrap();
    for body in [
        "await 1;",
        "Task.Run(Worker.Go()); class Worker { public static int Go() => 1; }",
        "Task.Run(Worker.Go); class Worker { public int Go() => 1; }",
        "Task.Run(Worker.Go); class Worker { public static async Task Go() {} }",
        "class Worker { static async void Go() {} }",
        "class Worker { static async Task Go(int await) {} }",
        "class Worker { static async Task Go() { int await = 7; } }",
        "class Worker { static async int Go() => 1; }",
        "class Worker { async Task Go() {} }",
        "class Worker { static void Go() { await Task.Delay(1); } }",
        "class Worker { static async Task Go(ref int x) {} }",
        "class Worker { static async Task Go(out string x) { x = null; } }",
        "class Worker { static async Task Go(string[] x) {} }",
        "class Worker { static async Task Go(Worker w) {} }",
        "class Worker { static async Task Go(Task x) {} }",
        "class Worker { static async Task<Task<int>> Go() => null; }",
        "struct S { public int X; } class Worker { static async Task<S> Go() => new S(); }",
        "class Worker { static async Task<int> Go() { return; } }",
        "class Worker { static async Task Go() { return 1; } }",
        "class Worker { static async Task Main(string[] args) { await Main(args); } }",
        "Task<int> t = Task.Delay(0);",
        "var value = Task.Delay(1).Result;",
        "var handle = new Task<int>();",
        "Task.Delay(1).IsCompleted = true;",
        "Task.Run(() => 1 + 2);",
        "Task.Run(() => null);",
        "Task.Run(() => { return 42; });",
        "Task.Run(async () => 42);",
        "Task.Run((int n) => n);",
        "int x = 2; Task.Run(() => x);",
        "int x = 2; Task.Run(() => W.F(x)); class W { public static int F(int n) => n; }",
        "Task.Run(() => W.F(W.F(1))); class W { public static int F(int n) => n; }",
        "Task.Run(W.F(42)); class W { public static int F(int n) => n; }",
        "var w = new W(); Task.Run(() => w.F()); class W { public int F() => 1; }",
        "Task.Run(() => W.F()); class W { private static int F() => 1; }",
        "Task.Run(() => W.F()); class W { public static async Task F() {} }",
        "Task.Run(() => W.F(null)); class W { public static void F(W other) {} }",
        "Task.Run(() => 42); class Task { public static int Run(int n) => n; }",
        "Task.Literal(42);",
        "Task.Run();",
        "Task.Delay(1).Wait(1);",
        "Task<int, int> invalid = null;",
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!("using System.Threading.Tasks;\n{body}\n"),
        )
        .unwrap();
        let check = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&check.stderr);
        assert!(
            !check.status.success()
                && stderr.contains("error CSXX")
                && !stderr.contains("panicked"),
            "{body}: {stderr}"
        );
        assert!(
            !stderr.contains("error CSXX2001"),
            "only missing entry point for {body}: {stderr}"
        );
    }
}
