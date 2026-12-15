//! A cancellation request shares only an atomic flag. Pressure both collectors
//! around token transfer, nested awaits, saved returns and pending exceptions.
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
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("Cancel.csxx"), PROGRAM).unwrap();
    for (flag, profile) in [(None, "Debug"), (Some("--release"), "Release")] {
        let compiled = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .args(["build", "Cancel.csxx"])
            .args(flag)
            .output()
            .unwrap();
        assert!(compiled.status.success(), "{compiled:?}");
        for stress in ["0", "1"] {
            let cwd = root.join(format!("{profile}-{stress}"));
            fs::create_dir(&cwd).unwrap();
            let exe = root.join(format!(
                "bin/{profile}/Cancel{}",
                std::env::consts::EXE_SUFFIX
            ));
            let mut child = Command::new(exe)
                .current_dir(cwd)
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
                    panic!("task deadline exceeded in {profile} with stress={stress}");
                }
                thread::sleep(Duration::from_millis(10));
            }
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{profile}, stress={stress}: {out:?}");
            assert_eq!(out.stdout, b"cancellation and roots OK\n");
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
            "struct S { public string Name; } class C { static async Task Go(S s) {} }",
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
