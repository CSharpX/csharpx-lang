//! Tokens share native state containing an atomic flag and a lock-protected
//! timer list. Exercise both collectors during token transfer, cancellation,
//! nested awaits, saved returns and pending exceptions.
use std::{
    fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const PROGRAM: &str = r#"using System;
using System.IO;
using System.Threading;
using System.Threading.Tasks;
using System.Text.Json;

var source = new CancellationTokenSource();
var token = source.Token;
if (token.IsCancellationRequested || source.IsCancellationRequested) return 1;
var transferred = await Work.Copy(token);
var running = Work.Observe(transferred);
var sibling = Work.Success();
for (int n = 0; !File.Exists("started"); n++) {
    if (n >= 5000) return 2;
    Thread.Sleep(1);
}
var delayed = Task.Delay(20000, token);
source.Cancel();
source.Cancel();
if (!source.IsCancellationRequested || !token.IsCancellationRequested ||
    !transferred.IsCancellationRequested) return 3;
if (!Work.Check(running) || !Work.Check(delayed)) return 4;
if ((await sibling)["ids"][0].GetInt32() != 42) return 5;

for (int round = 0; round < 10; round++) {
    var jobs = Work.Start();
    Work.Churn();
    for (int i = jobs.Length - 1; i >= 0; i--) {
        if (!Work.Check(jobs[i])) return 6;
    }
    var other = new CancellationTokenSource();
    await Task.Delay(0, other.Token);
    if (other.IsCancellationRequested) return 7;
}
Console.WriteLine("cancellation and roots OK");
return 0;

static class Work {
    public static async Task<CancellationToken> Copy(CancellationToken token) => token;

    public static void Churn() {
        for (int i = 0; i < 48; i++) {
            var garbage = new string[] { "row" + i };
        }
    }

    public static async Task Observe(CancellationToken token) {
        File.WriteAllText("started", "ready");
        for (int n = 0; !token.IsCancellationRequested; n++) {
            if (n >= 10000) throw new Exception("missing cancellation");
            Thread.Sleep(1);
        }
        try {
            token.ThrowIfCancellationRequested();
        } finally {
            Churn();
            try {
                await Task.Delay(10, token);
            } catch (OperationCanceledException nested) {
                Churn();
            }
        }
    }

    public static async Task<JsonElement> Success() {
        try {
            return JsonElement.Parse("{\"ids\":[42]}");
        } finally {
            Churn();
            var local = new CancellationTokenSource();
            local.Cancel();
            try {
                await Task.Delay(10, local.Token);
            } catch (OperationCanceledException nested) {
                Churn();
            }
        }
    }

    public static Task[] Start() {
        var local = new CancellationTokenSource();
        Task[] jobs = new Task[6];
        for (int i = 0; i < jobs.Length; i++) {
            if (i == 3) local.Cancel();
            jobs[i] = Task.Delay(20000, local.Token);
        }
        return jobs;
    }

    public static bool Check(Task job) {
        OperationCanceledException first = null;
        try {
            job.Wait();
            return false;
        } catch (OperationCanceledException ex) {
            first = ex;
        }
        Churn();
        try {
            job.Wait();
            return false;
        } catch (OperationCanceledException ex) {
            return first == ex && ex.Message.Length > 0 && job.IsCompleted;
        }
    }
}
"#;

#[test]
fn cancellation_is_cooperative_and_isolated_during_collection() {
    check_program(PROGRAM, b"cancellation and roots OK\n");
}

#[test]
fn cancelling_one_timer_set_preserves_other_deadlines_and_group_observers() {
    check_program(
        r#"using System;
using System.Threading;
using System.Threading.Tasks;

for (int round = 0; round < 6; round++) {
    var left = new CancellationTokenSource();
    var right = new CancellationTokenSource();
    var shortDelay = new CancellationTokenSource();
    var a = new Task[24];
    var b = new Task[24];
    for (int i = 0; i < a.Length; i++) {
        // Interleave distinct deadlines so removing one token's timers
        // exercises both directions of heap repair. All exceed the watchdog.
        a[i] = Task.Delay(120000 + i * 2, left.Token);
        b[i] = Task.Delay(120001 + (b.Length - i) * 2, right.Token);
    }
    var first = Task.WhenAll(a);
    var second = Task.WhenAll(b);
    var winner = Task.WhenAny(first, second);
    var both = Task.WhenAll(first, second);
    // With a single worker, this timer starts after the preceding tasks
    // have parked. Only its own expiration can finish it.
    var elapsed = Task.Delay(2, shortDelay.Token);
    if (await Task.WhenAny(elapsed, both) != elapsed) return 1;
    await elapsed;
    left.Cancel();
    left.Cancel();
    if (await winner != first || second.IsCompleted || both.IsCompleted) return 2;
    await Task.Run(() => right.Cancel());
    OperationCanceledException original = null;
    for (int pass = 0; pass < 2; pass++) {
        try { await both; return 3; }
        catch (OperationCanceledException error) {
            if (pass == 0) original = error;
            else if (error != original) return 4;
        }
    }
    if (await winner != first) return 5;
    for (int i = 0; i < a.Length; i++) {
        try { await a[i]; return 6; }
        catch (OperationCanceledException error) {}
        try { await b[i]; return 7; }
        catch (OperationCanceledException error) {}
    }
    await Task.Delay(1, shortDelay.Token);
}
Console.WriteLine("timer groups OK");
return 0;
"#,
        b"timer groups OK\n",
    );
}

fn check_program(program: &str, expected: &[u8]) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("Cancel.csxx"), program).unwrap();
    for (flag, profile) in [(None, "Debug"), (Some("--release"), "Release")] {
        let compiled = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .args(["build", "Cancel.csxx"])
            .args(flag)
            .output()
            .unwrap();
        assert!(compiled.status.success(), "{compiled:?}");
        for (stress, workers) in [("0", "4"), ("1", "4"), ("1", "1")] {
            let cwd = root.join(format!("{profile}-{stress}-{workers}"));
            fs::create_dir(&cwd).unwrap();
            let exe = root.join(format!(
                "bin/{profile}/Cancel{}",
                std::env::consts::EXE_SUFFIX
            ));
            let mut child = Command::new(exe)
                .current_dir(cwd)
                .env("CSXX_WORKERS", workers)
                .env("CSXX_GC_STRESS", stress)
                .env("CSXX_GC_STATS", "1")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(45);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!(
                        "task deadline exceeded in {profile}, stress={stress}, workers={workers}"
                    );
                }
                thread::sleep(Duration::from_millis(10));
            }
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "{profile}, stress={stress}, workers={workers}: {out:?}"
            );
            assert_eq!(out.stdout, expected);
            if stress == "1" {
                let stats = String::from_utf8(out.stderr).unwrap();
                let count = stats
                    .split_whitespace()
                    .find_map(|part| part.strip_prefix("collections=")?.parse::<usize>().ok())
                    .unwrap();
                assert!(count >= 100, "{stats}");
            }
        }
    }
}

#[test]
fn worker_boundaries_and_token_authority_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let too_many = (0..65)
        .map(|i| format!("int p{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    for (source, code) in [
        (
            "class C { static async Task Go(CancellationTokenSource owner) {} }",
            "CSXX2024",
        ),
        (
            "class C { static async Task Go(System.Text.Json.JsonElement e) {} }",
            "CSXX2024",
        ),
        (
            "struct S { public CancellationTokenSource Owner; } class C { static async Task Go(S s) {} }",
            "CSXX2024",
        ),
        (
            "interface I { void Edit(); } class C { static async Task Go(I value) {} }",
            "CSXX2024",
        ),
        (
            "class C { static async Task Go(Task<int> job) {} }",
            "CSXX2024",
        ),
        (
            &format!("class C {{ static async Task Go({too_many}) {{}} }}"),
            "CSXX2024",
        ),
        ("var t = new CancellationToken();", "CSXX2008"),
        ("new CancellationTokenSource().Token.Cancel();", "CSXX2008"),
        (
            "var s = new CancellationTokenSource(); s.Token.IsCancellationRequested = true;",
            "CSXX2010",
        ),
        (
            "Task.WhenAll(new CancellationTokenSource().Token);",
            "CSXX2024",
        ),
        ("int n = 0; Task.Run(static () => n++);", "CSXX2027"),
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!("using System.Threading;\nusing System.Threading.Tasks;\n{source}"),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains(code),
            "{source}: {error}"
        );
    }
}
