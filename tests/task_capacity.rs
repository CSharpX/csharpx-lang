//! Scheduler overload is synchronous. No job, HTTP transfer or captured
//! argument can escape a rejected launch. Keep one slot busy deterministically
//! so even a very fast machine exercises all of the error paths.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

const LIMIT: &str = r#"using System;
using System.Net.Http;
using System.Threading;
using System.Threading.Tasks;

var source = new CancellationTokenSource();
var token = source.Token;
var blocker = Task.Run(() => {
    while (!token.IsCancellationRequested) Thread.Sleep(1);
    return 42;
});
int count = 0;
int rejected = 0;
var client = new HttpClient();
try {
    for (int i = 0; i < 256; i++) {
        try {
            Task.Run(() => Interlocked.Increment(ref count));
            return 2;
        } catch (InvalidOperationException error) {
            if (error.Message != "Task scheduler capacity exhausted.") return 3;
            rejected++;
        }
    }
    try {
        var value = new Envelope(Work.Note(1), Work.Submit(), Work.Note(2));
        return 4;
    } catch (InvalidOperationException error) {
        rejected++;
    }
    try {
        // No network request is needed. Admission precedes transport URL validation.
        client.GetAsync("ftp://example.invalid/");
        return 5;
    } catch (InvalidOperationException error) {
        rejected++;
    }
    try {
        client.Get("ftp://example.invalid/");
        return 6;
    } catch (InvalidOperationException error) {
        rejected++;
    }
} finally {
    source.Cancel();
}
Console.WriteLine(await blocker);
Console.WriteLine(count);
Console.WriteLine(rejected);

// A rejection inside an admitted job is cached by that job. It must not
// leak into the next worker's exception state, even after a collection.
var nested = Task.Run(() => { Task.Delay(1); return 7; });
Exception first = null;
for (int i = 0; i < 2; i++) {
    try { await nested; return 8; }
    catch (InvalidOperationException error) {
        if (i == 0) first = error;
        else if (error != first) return 9;
    }
}
try { await client.GetAsync("ftp://example.invalid/"); return 10; }
catch (HttpRequestException error) { Console.WriteLine("transport resumed"); }
Console.WriteLine(await Task.Run(() => 123));
return 0;

class Envelope {
    public Envelope(int x, Task task, int y) { Console.WriteLine("constructor must not run"); }
}

static class Work {
    public static int Note(int n) { Console.WriteLine(n); return n; }
    public static Task Submit() => Task.Delay(1);
}
"#;

const QUEUE: &str = r#"using System;
using System.Threading;
using System.Threading.Tasks;

var source = new CancellationTokenSource();
var blocker = Task.Run(() => {
    while (!source.Token.IsCancellationRequested) Thread.Sleep(1);
});
int count = 0;
try {
    // All 255 jobs stay queued behind blocker on the sole worker, even
    // after their handles are collected. The next launch must be rejected.
    for (int i = 0; i < 255; i++) Task.Run(() => Interlocked.Increment(ref count));
    Task.Run(() => Interlocked.Increment(ref count));
    return 1;
} catch (InvalidOperationException error) {
    Console.WriteLine(error.Message);
} finally {
    source.Cancel();
}
await blocker;
Console.WriteLine(await Task.Run(() => count));
return 0;
"#;

const CONTENDED: &str = r#"using System;
using System.Threading;
using System.Threading.Tasks;

// Four active workers contend for a fifth slot. None can finish until all
// four have attempted a submission, so exactly one child must be admitted.
for (int pass = 0; pass < 32; pass++) {
    var jobs = new Task<int>[4];
    int started = 0;
    int submitted = 0;
    for (int i = 0; i < jobs.Length; i++) {
        jobs[i] = Task.Run(async () => {
            Interlocked.Increment(ref started);
            while (started != 4) Thread.Sleep(1);
            Task<int> nested = null;
            try {
                nested = Task.Run(() => 42);
            } catch (InvalidOperationException error) {
                return 0;
            } finally {
                Interlocked.Increment(ref submitted);
                while (submitted != 4) Thread.Sleep(1);
            }
            return await nested;
        });
    }
    int sum = 0;
    foreach (var job in jobs) sum += await job;
    if (sum != 42) return 1;
}
Console.WriteLine("resumed");
return 0;
"#;

fn build(dir: &Path, source: &str, release: bool) -> PathBuf {
    fs::write(dir.join("Overload.csxx"), source).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir)
        .args(["build", "Overload.csxx"])
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let profile = if release { "Release" } else { "Debug" };
    dir.join(format!("bin/{profile}/Overload{EXE_SUFFIX}"))
}

fn run(exe: &Path, max_jobs: &str, timeout_ms: &str, workers: &str, stress: &str) -> Output {
    let mut child = Command::new(exe)
        .env("CSXX_MAX_JOBS", max_jobs)
        .env("CSXX_QUEUE_TIMEOUT_MS", timeout_ms)
        .env("CSXX_WORKERS", workers)
        .env("CSXX_GC_STRESS", stress)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "scheduler stalled with max_jobs={max_jobs}, timeout_ms={timeout_ms}, workers={workers}, stress={stress}"
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn saturated_launch_releases_inputs_and_preserves_exception_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    for release in [false, true] {
        let exe = build(dir.path(), LIMIT, release);
        for workers in ["1", "4"] {
            for stress in ["0", "1"] {
                let out = run(&exe, "1", "5000", workers, stress);
                assert!(out.status.success(), "{out:?}");
                assert_eq!(out.stdout, b"1\n42\n0\n259\ntransport resumed\n123\n");
            }
        }
    }
}

#[test]
fn full_compute_queue_can_reject_immediately_or_after_a_deadline() {
    let dir = tempfile::tempdir().unwrap();
    for release in [false, true] {
        let exe = build(dir.path(), QUEUE, release);
        for timeout in ["0", "3"] {
            let out = run(&exe, "65536", timeout, "1", "1");
            assert!(out.status.success(), "{out:?}");
            assert_eq!(out.stdout, b"Task scheduler capacity exhausted.\n255\n");
        }
    }
}

#[test]
fn nested_workers_can_race_for_one_slot_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    for release in [false, true] {
        let exe = build(dir.path(), CONTENDED, release);
        let out = run(&exe, "5", "0", "4", "1");
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"resumed\n");
    }
}

#[test]
fn invalid_limits_fail_before_running_user_work() {
    let dir = tempfile::tempdir().unwrap();
    let exe = build(
        dir.path(),
        "using System.Threading.Tasks;\nawait Task.Delay(1);",
        false,
    );
    for (jobs, timeout, error) in [
        ("0", "1", "CSXX_MAX_JOBS must be between 1 and 65536"),
        ("65537", "1", "CSXX_MAX_JOBS must be between 1 and 65536"),
        (
            "9999999999999999999",
            "1",
            "CSXX_MAX_JOBS must be between 1 and 65536",
        ),
        (
            "1",
            "60001",
            "CSXX_QUEUE_TIMEOUT_MS must be between 0 and 60000",
        ),
        (
            "1",
            "-1",
            "CSXX_QUEUE_TIMEOUT_MS must be between 0 and 60000",
        ),
        (
            "1",
            "1ms",
            "CSXX_QUEUE_TIMEOUT_MS must be between 0 and 60000",
        ),
    ] {
        let out = run(&exe, jobs, timeout, "1", "0");
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(error),
            "{out:?}"
        );
    }
}
