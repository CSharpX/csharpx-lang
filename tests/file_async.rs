//! Asynchronous I/O must make progress even when all compute workers are
//! occupied. The test programs run in separate processes with hard deadlines.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn build(root: &Path, source: &str, release: bool) -> PathBuf {
    fs::write(root.join("Files.csxx"), source).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["build", "Files.csxx"])
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let profile = if release { "Release" } else { "Debug" };
    root.join(format!("bin/{profile}/Files{EXE_SUFFIX}"))
}

fn run(exe: &Path, cwd: &Path, workers: &str, files: &str, jobs: &str) -> Output {
    run_with_profile(exe, cwd, workers, files, jobs, false)
}

fn run_with_profile(
    exe: &Path,
    cwd: &Path,
    workers: &str,
    files: &str,
    jobs: &str,
    profile: bool,
) -> Output {
    let mut command = Command::new(exe);
    if profile {
        command.env("CSXX_GC_PROFILE", cwd.join("profile.json"));
    } else {
        command.env_remove("CSXX_GC_PROFILE");
    }
    let mut child = command
        .current_dir(cwd)
        .env("CSXX_WORKERS", workers)
        .env("CSXX_FILE_WORKERS", files)
        .env("CSXX_MAX_JOBS", jobs)
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_GC_STATS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("file task stalled with {workers} compute and {files} file worker(s)");
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

fn success(out: Output, expected: &str) {
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    assert_eq!(out.stdout, expected.as_bytes());
}

#[test]
fn detached_jobs_complete_and_cross_thread_results_survive_collection() {
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("native/file_async.csxx");
    for release in [false, true] {
        let exe = build(dir.path(), source, release);
        for workers in ["1", "4"] {
            let cwd = dir.path().join(format!("work-{release}-{workers}"));
            fs::create_dir(&cwd).unwrap();
            success(run(&exe, &cwd, workers, workers, "65536"), "files OK\n");
            for i in 0..24 {
                assert_eq!(
                    fs::read_to_string(cwd.join(format!("detached-{i}"))).unwrap(),
                    format!("final {i}")
                );
            }
        }
    }
}

const BLOCKED: &str = r#"using System;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

var stop = new CancellationTokenSource();
int active = 0;
var blocker = Task.Run(() => {
    Interlocked.Increment(ref active);
    while (!stop.IsCancellationRequested) Thread.Sleep(1);
    return 23;
});
try {
    while (active == 0) Thread.Sleep(1);
    // The only compute thread remains busy until the finally below.
    await File.WriteAllTextAsync("test.txt", "a");
    await File.AppendAllTextAsync("test.txt", "b");
    if (await File.ReadAllTextAsync("test.txt") != "ab") return 1;
} finally {
    stop.Cancel();
}
Console.WriteLine(await blocker);
return 0;
"#;

#[test]
fn a_blocked_compute_worker_does_not_block_io() {
    let dir = tempfile::tempdir().unwrap();
    let app = build(dir.path(), BLOCKED, true);
    success(run(&app, dir.path(), "1", "1", "2"), "23\n");
}

const ADMISSION: &str = r#"using System;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

var stop = new CancellationTokenSource();
var blocker = Task.Run(() => {
    while (!stop.IsCancellationRequested) Thread.Sleep(1);
});
try {
    try { File.WriteAllTextAsync("victim", "bad"); return 1; }
    catch (InvalidOperationException error) {}
    if (File.Exists("victim")) return 2;
    var canceled = new CancellationTokenSource();
    canceled.Cancel();
    var read = File.ReadAllTextAsync("absent", canceled.Token);
    if (!read.IsCompleted) return 3;
    try { await read; return 4; }
    catch (OperationCanceledException error) {}
} finally {
    stop.Cancel();
}
await blocker;
await File.WriteAllTextAsync("ok", "recovered");
Console.WriteLine(await File.ReadAllTextAsync("ok"));
return 0;
"#;

#[test]
fn file_jobs_use_the_shared_capacity_limit_and_release_it_on_completion() {
    let dir = tempfile::tempdir().unwrap();
    let app = build(dir.path(), ADMISSION, true);
    success(run(&app, dir.path(), "1", "1", "1"), "recovered\n");
    for invalid in ["0", "33", "-1", "x"] {
        let out = run(&app, dir.path(), "1", invalid, "1");
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr)
                .contains("CSXX_FILE_WORKERS must be between 1 and 32"),
            "{out:?}"
        );
    }
}

const FORMATS: &str = r#"using System;
using System.IO;
using System.Threading;

int failures = 0;
string missing = null;
try { File.ReadAllTextAsync(missing); }
catch (ArgumentNullException e) { failures++; }
try { File.WriteAllTextAsync("", "ignored"); }
catch (ArgumentException e) { failures++; }
CancellationToken token = null;
try { File.AppendAllTextAsync("unchanged", "x", token); }
catch (ArgumentNullException e) { failures++; }
if (File.Exists("unchanged")) return 1;
var invalidPath = File.ReadAllTextAsync("nul\0path");
try { await invalidPath; }
catch (ArgumentException e) { failures++; }
var invalidInput = File.ReadAllTextAsync("invalid.bin");
try { await invalidInput; }
catch (IOException e) { failures++; }
var invalidParent = File.WriteAllTextAsync("no-such-dir/file", "x");
try { await invalidParent; }
catch (IOException e) { failures++; }
Console.WriteLine(failures);

var data = await File.ReadAllTextAsync("in.txt");
await File.WriteAllTextAsync("file ★.txt", data);
await File.AppendAllTextAsync("file ★.txt", "\0tail");
if (File.ReadAllText("file ★.txt") != data + "\0tail") return 2;
await File.WriteAllTextAsync("null.txt", "overwritten");
await File.WriteAllTextAsync("null.txt", null);
await File.AppendAllTextAsync("null.txt", null);
if (await File.ReadAllTextAsync("null.txt") != "") return 3;
Console.WriteLine("OK");
return 0;
"#;

#[test]
fn file_errors_are_catchable_and_utf8_roundtrips_across_chunk_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    // The first scalar straddles a 16 KiB read, later ones straddle writes.
    let text = format!("{}🚀\0{}\r\n", "X".repeat(16380), "🦀".repeat(17000));
    fs::write(dir.path().join("in.txt"), format!("\u{feff}{text}")).unwrap();
    fs::write(dir.path().join("invalid.bin"), b"hello\xff").unwrap();
    for release in [false, true] {
        let app = build(dir.path(), FORMATS, release);
        success(run(&app, dir.path(), "1", "1", "65536"), "6\nOK\n");
        assert_eq!(
            fs::read_to_string(dir.path().join("file ★.txt")).unwrap(),
            format!("{text}\0tail")
        );
    }
}

#[cfg(unix)]
fn create_fifo(root: &Path) {
    assert!(
        Command::new("mkfifo")
            .current_dir(root)
            .arg("held.pipe")
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(unix)]
#[test]
fn a_cancellable_deadline_wins_before_a_blocked_file_batch_can_close() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"using System;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

var stop = new CancellationTokenSource();
// The sole file worker cannot finish its FIFO read until we open the writer.
// Keep that read independent so cancellation cannot skip the open handshake.
var held = File.ReadAllLinesAsync("held.pipe");
var queued = File.ReadAllLinesAsync("never-opened", stop.Token);
var batch = Task.WhenAll(held, queued);
var deadline = Task.Delay(25, stop.Token);
var race = Task.WhenAny(batch, deadline);
bool won = await race == deadline && !batch.IsCompleted && !queued.IsCompleted;
await deadline;
stop.Cancel();
File.WriteAllText("held.pipe", "42\n");
if (!won) return 1;
try { await batch; return 2; }
catch (OperationCanceledException canceled) {}
if ((await held)[0] != "42" || !queued.IsCompleted || await race != deadline) return 3;
// A cancellation after expiry must not change the cached outcome.
await deadline;
Console.WriteLine("deadline won");
return 0;
"#;
    let app = build(dir.path(), source, true);
    create_fifo(dir.path());
    success(run(&app, dir.path(), "1", "1", "3"), "deadline won\n");
}

#[cfg(unix)]
#[test]
fn cancellation_while_queued_does_not_open_or_truncate_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let app = build(
        dir.path(),
        r#"using System;
using System.IO;
using System.Threading;

var source = new CancellationTokenSource();
var first = File.ReadAllTextAsync("held.pipe");
var queued = File.WriteAllTextAsync("victim", "bad", source.Token);
source.Cancel();
// The canceled request must finish even though the sole file worker
// is waiting for this program to open the other end of the FIFO.
try { await queued; return 3; }
catch (OperationCanceledException e) { Console.WriteLine("canceled"); }
if (first.IsCompleted || !queued.IsCompleted) return 1;
File.WriteAllText("held.pipe", "release");
if (await first != "release") return 2;
return 0;
"#,
        true,
    );
    fs::write(dir.path().join("victim"), "safe").unwrap();
    create_fifo(dir.path());
    success(
        run_with_profile(&app, dir.path(), "1", "1", "2", true),
        "canceled\n",
    );
    assert_eq!(fs::read(dir.path().join("victim")).unwrap(), b"safe");
    let records = io_records(dir.path());
    assert_eq!(records.len(), 2);
    let canceled = records
        .iter()
        .find(|r| r["kind"] == "file.write_text")
        .unwrap();
    assert_eq!(canceled["canceled_in_queue"], true);
    let blocked = records
        .iter()
        .find(|r| r["kind"] == "file.read_text")
        .unwrap();
    assert_eq!(blocked["canceled_in_queue"], false);
    assert!(
        canceled["completed_ns"].as_u64().unwrap() <= blocked["completed_ns"].as_u64().unwrap()
    );
}

#[test]
fn qualified_file_calls_work_without_task_imports_and_bad_signatures_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let app = build(
        dir.path(),
        r#"await System.IO.File.WriteAllTextAsync("test", "42");
System.Console.WriteLine(await System.IO.File.ReadAllTextAsync("test"));"#,
        false,
    );
    success(run(&app, dir.path(), "1", "1", "1"), "42\n");
    for (code, statement) in [
        ("CSXX2008", r#"await File.ReadAllTextAsync();"#),
        ("CSXX2008", r#"await File.WriteAllTextAsync("x");"#),
        (
            "CSXX2008",
            r#"await File.ReadAllTextAsync("x", null, null);"#,
        ),
        ("CSXX2003", r#"await File.ReadAllTextAsync("x", 42);"#),
        ("CSXX2003", r#"await File.AppendAllTextAsync("x", 42);"#),
        ("CSXX2003", r#"Task<int> t = File.ReadAllTextAsync("x");"#),
        (
            "CSXX2003",
            r#"var x = await File.WriteAllTextAsync("x", "y");"#,
        ),
        (
            "CSXX2024",
            r#"class P { static void Main() { await File.ReadAllTextAsync("x"); } }"#,
        ),
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!("using System.IO; using System.Threading.Tasks;\n{statement}"),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(code),
            "{out:?}"
        );
    }
}

#[test]
fn line_endings_snapshot_bom_empty_files_and_cancelled_appends() {
    let dir = tempfile::tempdir().unwrap();
    let source = r#"using System;
using System.IO;
using System.Threading;
using System.Threading.Tasks;
var stop = new CancellationTokenSource();
var input = await File.ReadAllLinesAsync("input", stop.Token);
if (input.Length != 5 || input[0].Length != 16381 || input[1] != "🚀" ||
    input[2] != "" || input[3] != "last\0part" || input[4] != "z") return 1;
string[] rows = { "old", null, "", "🦀\0" };
var write = File.WriteAllLinesAsync("out", rows, stop.Token);
rows[0] = "changed";
await write;
await File.AppendAllLinesAsync("out", new string[] { "tail" });
await File.WriteAllLinesAsync("empty", new string[0]);
if ((await File.ReadAllLinesAsync("empty")).Length != 0) return 2;
stop.Cancel();
try { await File.AppendAllLinesAsync("out", rows, stop.Token); return 3; }
catch (OperationCanceledException e) {}
try { File.WriteAllLinesAsync("out", null); return 4; }
catch (ArgumentNullException e) {}
var read = File.ReadAllLinesAsync("out");
var result = await Task.WhenAll(read, read);
if (result[0] != result[1] || result[1].Length != 5) return 5;
Console.WriteLine("verified");
return 0;"#;
    let path = dir.path();
    fs::write(
        path.join("input"),
        format!("\u{feff}{}\r\n🚀\r\rlast\0part\nz", "a".repeat(16381)),
    )
    .unwrap();
    for release in [false, true] {
        let app = build(path, source, release);
        // A group needs no extra compute slot, even when it observes duplicates.
        success(run(&app, path, "1", "1", "1"), "verified\n");
        let expected = "old\n\n\n🦀\0\ntail\n";
        let newline = if cfg!(windows) { "\r\n" } else { "\n" };
        assert_eq!(
            fs::read_to_string(path.join("out")).unwrap(),
            expected.replace('\n', newline)
        );
    }
}

#[test]
fn stream_transfers_retain_files_and_buffers_after_owner_collection() {
    let dir = tempfile::tempdir().unwrap();
    let expected = (0..65543).map(|i| (i * 37) as u8).collect::<Vec<_>>();
    for release in [false, true] {
        let native = build(
            dir.path(),
            include_str!("native/stream_async.csxx"),
            release,
        );
        for workers in ["1", "4"] {
            let cwd = tempfile::tempdir().unwrap();
            success(
                run(&native, cwd.path(), workers, workers, "65536"),
                "transfers OK\n",
            );
            for i in 0..16 {
                let output = fs::read(cwd.path().join(format!("orphan-{i}"))).unwrap();
                assert!(output == expected, "detached write {i} did not finish");
            }
            assert!(fs::read(cwd.path().join("copy.bin")).unwrap() == expected[1..65542]);
        }
        let shared = build(
            dir.path(),
            include_str!("compatibility/match/async_streams.csxx"),
            release,
        );
        let cwd = tempfile::tempdir().unwrap();
        success(
            run(&shared, cwd.path(), "1", "1", "65536"),
            "4\nexists\n4\n4\n255\n3\n7\n7\ncancel\n0\nFalse\n7\n8\n",
        );
        assert_eq!(
            fs::read(cwd.path().join("second.bin")).unwrap(),
            [0, 255, 128, 7, 255, 128, 7, 42]
        );
    }
}

#[cfg(unix)]
#[test]
fn a_queued_copy_excludes_conflicting_operations_and_cancel_releases_both_streams() {
    let dir = tempfile::tempdir().unwrap();
    create_fifo(dir.path());
    let program = r#"using System;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

var stop = new CancellationTokenSource();
File.WriteAllBytes("in.bin", [11, 22, 33]);
await using var input = File.OpenRead("in.bin");
await using var output = File.Create("out.bin");
// The file pool has exactly one worker and no writer for this FIFO yet.
var held = File.ReadAllTextAsync("held.pipe");
var copy = input.CopyToAsync(output, 1, stop.Token);
var tick = Task.Run(async () => { await Task.Delay(5); return 42; });
if (await tick != 42 || copy.IsCompleted || held.IsCompleted) return 1;
try { input.ReadByte(); return 2; } catch (InvalidOperationException busy) {}
try { output.Position = 9; return 3; } catch (InvalidOperationException busy) {}
try { input.Close(); return 4; } catch (InvalidOperationException busy) {}
try { await output.DisposeAsync(); return 5; } catch (InvalidOperationException busy) {}
try { output.FlushAsync(); return 6; } catch (InvalidOperationException busy) {}
try { input.CopyToAsync(output); return 7; } catch (InvalidOperationException busy) {}
stop.Cancel();
File.WriteAllText("held.pipe", "release");
if (await held != "release") return 8;
try { await copy; return 9; } catch (OperationCanceledException canceled) {}
if (input.Position != 0 || output.Position != 0) return 10;
await input.CopyToAsync(output);
await output.FlushAsync();
Console.WriteLine(output.Length);
return 0;"#;
    for release in [false, true] {
        let app = build(dir.path(), program, release);
        success(run(&app, dir.path(), "1", "1", "65536"), "3\n");
        assert_eq!(fs::read(dir.path().join("out.bin")).unwrap(), [11, 22, 33]);
    }
}

#[test]
fn stream_validation_precancellation_and_job_rejection_are_recoverable() {
    let dir = tempfile::tempdir().unwrap();
    let program = r#"using System;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

var stop = new CancellationTokenSource();
var held = Task.Delay(60000, stop.Token);
var token = new CancellationTokenSource();
token.Cancel();
using var input = new MemoryStream(new byte[] { 42 });
await using var output = File.Create("dest");
var buffer = new byte[4];
try { output.ReadAsync(buffer, -1, 1); return 1; } catch (ArgumentOutOfRangeException error) {}
try { output.ReadAsync(buffer, 2, 3); return 2; } catch (ArgumentException error) {}
try { output.WriteAsync(null, 0, 0); return 3; } catch (ArgumentNullException error) {}
try { output.CopyToAsync(null); return 4; } catch (ArgumentNullException error) {}
try { output.CopyToAsync(output); return 5; } catch (ArgumentException error) {}
try { output.FlushAsync(null); return 6; } catch (ArgumentNullException error) {}
var canceled = input.CopyToAsync(output, token.Token);
if (!canceled.IsCompleted) return 7;
try { await canceled; return 8; } catch (OperationCanceledException expected) {}
try { await output.ReadAsync(buffer, 0, 2, token.Token); return 9; } catch (OperationCanceledException expected) {}
if (await output.ReadAsync(buffer, 4, 0) != 0) return 10;
try { input.CopyToAsync(output); return 11; } catch (InvalidOperationException full) {}
if (input.Position != 0 || output.Position != 0) return 12;
stop.Cancel();
try { await held; } catch (OperationCanceledException expected) {}
await input.CopyToAsync(output);
await output.DisposeAsync();
try { output.FlushAsync(); return 13; } catch (ObjectDisposedException expected) {}
Console.WriteLine(File.ReadAllBytes("dest")[0]);
return 0;"#;
    let binary = build(dir.path(), program, true);
    success(run(&binary, dir.path(), "1", "1", "1"), "42\n");
}

#[test]
fn create_new_has_one_winner_and_append_preserves_the_original_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let program = r#"using System;
using System.IO;
using System.Threading.Tasks;

string path = "winner.bin";
if (args.Length == 0)
{
    await using var tail = File.Open(path, FileMode.Append);
    if (tail.Position != 1 || tail.CanRead) return 3;
    try { tail.Position = 0; await tail.WriteAsync([99], 0, 1); return 4; }
    catch (IOException expected) {}
    tail.Position = 1;
    await tail.WriteAsync([255], 0, 1);
    return 0;
}
try
{
    await using var output = File.Open(path, FileMode.CreateNew);
    byte[] data = [byte.Parse(args[0])];
    await output.WriteAsync(data, 0, 1);
    return 0;
}
catch (IOException exists) { return 2; }
catch (UnauthorizedAccessException denied) { return 2; }"#;
    let app = build(dir.path(), program, true);
    let mut contenders = (1..=8)
        .map(|id| {
            (
                id,
                Command::new(&app)
                    .arg(id.to_string())
                    .current_dir(dir.path())
                    .spawn()
                    .unwrap(),
            )
        })
        .collect::<Vec<_>>();
    let mut winners = vec![];
    for (id, child) in &mut contenders {
        match child.wait().unwrap().code() {
            Some(0) => winners.push(*id as u8),
            Some(2) => (),
            unexpected => panic!("unexpected creation status {unexpected:?}"),
        }
    }
    assert_eq!(winners.len(), 1);
    assert_eq!(fs::read(dir.path().join("winner.bin")).unwrap(), winners);
    success(run(&app, dir.path(), "1", "1", "65536"), "");
    assert_eq!(
        fs::read(dir.path().join("winner.bin")).unwrap(),
        [winners[0], 255]
    );
}

fn io_records(cwd: &Path) -> Vec<serde_json::Value> {
    let data = fs::read_to_string(cwd.join("profile.json")).unwrap();
    assert!(
        !data.contains("victim") && !data.contains("secret.bin") && !data.contains("held.pipe")
    );
    let profile: serde_json::Value = serde_json::from_str(&data).unwrap();
    profile["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|event| {
            let io = event.get("io")?;
            assert_eq!(event["type"], "heap");
            let submitted = io["submitted_ns"].as_u64().unwrap();
            let started = io["started_ns"].as_u64().unwrap();
            let completed = io["completed_ns"].as_u64().unwrap();
            assert!(
                submitted > 0 && submitted <= started && started <= completed,
                "{io}"
            );
            let resume = io.get("resumed_ns").unwrap();
            assert!(
                resume.is_null() || completed <= resume.as_u64().unwrap(),
                "{io}"
            );
            Some(io.clone())
        })
        .collect()
}

#[test]
fn file_timings_do_not_invent_resume_events_for_blocking_waits_or_empty_work() {
    let dir = tempfile::tempdir().unwrap();
    let app = build(
        dir.path(),
        r#"using System;
using System.IO;
using System.Buffers;
using var owner = MemoryPool<byte>.Shared.Rent(32);
using var stream = File.Create("secret.bin");
var slice = owner.Memory.Slice(1, 7);
stream.WriteAsync(slice).Wait();
stream.FlushAsync().Wait();
stream.Position = 0;
if (stream.ReadAsync(Memory<byte>.Empty).Result != 0) return 1;
var read = stream.ReadAsync(slice);
if (read.Result != 7 || read.Result != 7) return 2;
Console.WriteLine("ok");
return 0;
"#,
        true,
    );
    success(
        run_with_profile(&app, dir.path(), "1", "1", "64", true),
        "ok\n",
    );
    let records = io_records(dir.path());
    assert_eq!(records.len(), 3);
    for kind in ["stream.read", "stream.write", "stream.flush"] {
        let row = records.iter().find(|r| r["kind"] == kind).unwrap();
        assert_eq!(row["canceled_in_queue"], false);
        assert!(row["resumed_ns"].is_null());
    }
}

#[test]
#[cfg(unix)]
fn file_profile_tracks_actual_resume_after_the_private_worker_heap_is_published() {
    let dir = tempfile::tempdir().unwrap();
    create_fifo(dir.path());
    let app = build(
        dir.path(),
        r#"using System;
using System.IO;
using System.Threading.Tasks;
Console.WriteLine(await Work.Run());
static class Work {
    public static async Task<int> Run() {
        var held = File.ReadAllTextAsync("held.pipe");
        // Only one compute worker. The writer cannot run until we suspend.
        var writer = Task.Run(() => { File.WriteAllText("held.pipe", "42"); return 1; });
        string result = await held;
        await writer;
        return int.Parse(result);
    }
}"#,
        true,
    );
    success(
        run_with_profile(&app, dir.path(), "1", "1", "64", true),
        "42\n",
    );
    let records = io_records(dir.path());
    assert_eq!(records.len(), 1);
    assert!(records[0]["resumed_ns"].is_u64());
}
