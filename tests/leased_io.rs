//! A stream owns a lease until the worker has stopped touching its buffer.
//! Run real native programs in fresh directories and bound blocking FIFO tests.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn build(root: &Path, source: &str, release: bool) -> PathBuf {
    fs::write(root.join("Program.csxx"), source).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["build", "Program.csxx"])
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let mode = if release { "Release" } else { "Debug" };
    root.join(format!("bin/{mode}/Program{EXE_SUFFIX}"))
}

fn run(app: &Path, cwd: &Path, args: &[&str], jobs: &str, stress: bool) -> Output {
    let mut child = Command::new(app)
        .current_dir(cwd)
        .args(args)
        .env("CSXX_WORKERS", "1")
        .env("CSXX_FILE_WORKERS", "1")
        .env("CSXX_MAX_JOBS", jobs)
        .env_remove("CSXX_GC_PROFILE")
        .env("CSXX_GC_STATS", "0")
        .env("CSXX_GC_STRESS", if stress { "1" } else { "0" })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("leased stream operation stalled");
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

fn success(result: Output, expected: &str) {
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{result:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout).replace("\r\n", "\n"),
        expected
    );
}

#[test]
fn leased_copy_verifies_short_final_blocks_and_preserves_existing_files() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let source = include_str!("../examples/LeasedCopy/Program.csxx");
    for release in [false, true] {
        let app = build(cwd, source, release);
        let execute = |args: &[&str]| run(&app, cwd, args, "8", true);
        success(
            execute(&[]),
            "Verified 131073 bytes with one pooled buffer\n",
        );
        assert_eq!(execute(&["only-source"]).status.code(), Some(2));
        assert_eq!(execute(&["missing", "unused"]).status.code(), Some(1));
        assert!(!cwd.join("unused").exists());
        for n in [0, 1, 65535, 65536, 65537, 131073] {
            let payload: Vec<u8> = (0..n).map(|i| (i * 17 + (i >> 9)) as u8).collect();
            let dest = format!("out-{n}-{release}.bin");
            fs::write(cwd.join("input data.bin"), &payload).unwrap();
            success(
                execute(&["input data.bin", &dest]),
                &format!("Verified {n} bytes with one pooled buffer\n"),
            );
            assert!(fs::read(cwd.join(&dest)).unwrap() == payload);
            if n == 1 {
                fs::write(cwd.join("input data.bin"), b"changed").unwrap();
                assert_eq!(execute(&["input data.bin", &dest]).status.code(), Some(1));
                assert!(fs::read(cwd.join(&dest)).unwrap() == payload);
            }
        }
    }
}

#[test]
fn memory_file_ranges_cancellation_capacity_and_worker_faults_are_recoverable() {
    let source = r#"using System;
using System.Buffers;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

var stop = new CancellationTokenSource();
var held = Task.Delay(60000, stop.Token);
var canceled = new CancellationTokenSource();
canceled.Cancel();
using var source = File.OpenRead("source");
using var dest = File.Open("dest", FileMode.Append);
using IMemoryOwner<byte> owner = MemoryPool<byte>.Shared.Rent(64);
Memory<byte> target = owner.Memory.Slice(4, 32);
ReadOnlyMemory<byte> read = target;
Tools.Fill(owner.Memory, 21);

// Zero-length and pre-canceled transfers consume no job slot.
if (await source.ReadAsync(Memory<byte>.Empty) != 0) return 1;
await dest.WriteAsync(ReadOnlyMemory<byte>.Empty);
try { await source.ReadAsync(target, canceled.Token); return 2; }
catch (OperationCanceledException expected) {}
try { await dest.WriteAsync(read, canceled.Token); return 3; }
catch (OperationCanceledException expected) {}
try { source.ReadAsync(target); return 4; }
catch (InvalidOperationException full) {}
try { dest.WriteAsync(read); return 5; }
catch (InvalidOperationException full) {}
if (source.Position != 0 || dest.Position != 1) return 6;
stop.Cancel();
try { await held; } catch (OperationCanceledException expected) {}

// A short read touches only the actual range. The following read returns EOF.
if (await source.ReadAsync(target) != 3 || await source.ReadAsync(target) != 0) return 7;
if (source.Position != 3 || !Tools.Check(owner.Memory)) return 8;
dest.Position = 0;
var failed = dest.WriteAsync(read.Slice(0, 3));
try { await failed; return 9; } catch (IOException expected) {}
try { await failed; return 10; } catch (IOException expected) {}
if (dest.Position != 0) return 11;
dest.Position = 1;
await dest.WriteAsync(read.Slice(0, 3));
if (dest.Position != 4 || !Tools.Check(owner.Memory)) return 12;
dest.Dispose();
try { await dest.WriteAsync(read); return 13; } catch (ObjectDisposedException expected) {}
Console.WriteLine("recovered");
return 0;

static class Tools
{
    public static void Fill(Memory<byte> data, byte value) { data.Span.Fill(value); }
    public static bool Check(ReadOnlyMemory<byte> data)
    {
        var bytes = data.Span;
        return bytes[3] == 21 && bytes[4] == 42 && bytes[5] == 0 && bytes[6] == 255 && bytes[7] == 21;
    }
}"#;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    fs::write(cwd.join("source"), [42, 0, 255]).unwrap();
    for release in [false, true] {
        fs::write(cwd.join("dest"), [7]).unwrap();
        let app = build(cwd, source, release);
        success(run(&app, cwd, &[], "1", true), "recovered\n");
        assert_eq!(fs::read(cwd.join("dest")).unwrap(), [7, 42, 0, 255]);
    }
}

#[cfg(unix)]
#[test]
fn queued_io_survives_disposal_and_collection_without_lending_the_buffer_twice() {
    let program = r#"using System;
using System.Buffers;
using System.IO;
using System.Threading;
using System.Threading.Tasks;

using var input = File.OpenRead("input");
using var output = File.Create("output");
using var skipped = File.Create("skipped");

// The single file worker cannot finish until this process writes the FIFO.
var deadline = new CancellationTokenSource();
var stop = new CancellationTokenSource();
IMemoryOwner<byte> replacement = null;
Task write = null;
Task<int> read = null;
Task cancel = null;
bool early = false;
var held = File.ReadAllTextAsync("hold.pipe");
try
{
    write = Probe.WriteAndDispose(output);
    read = Probe.ReadAndDispose(input);
    cancel = Probe.CancelAndReturn(skipped, stop.Token);
    var timeout = Task.Delay(3000, deadline.Token);
    var race = Task.WhenAny(cancel, timeout);
    stop.Cancel();
    stop.Cancel();
    early = await race == cancel && cancel.IsCompleted;
    if (early)
    {
        try { await cancel; return 7; } catch (OperationCanceledException expected) {}
        if (skipped.Position != 0) return 13;
    }
    if (read.IsCompleted || write.IsCompleted || held.IsCompleted) return 1;
    try { input.Close(); return 2; } catch (InvalidOperationException expected) {}
    try { await output.DisposeAsync(); return 3; } catch (InvalidOperationException expected) {}
    try { input.Position = 0; return 4; } catch (InvalidOperationException expected) {}
    // A read-only handle must check the reservation before skipping writeback.
    try { input.Flush(true); return 14; } catch (InvalidOperationException expected) {}
    try { output.Flush(false); return 15; } catch (InvalidOperationException expected) {}
    try { output.Flush(true); return 16; } catch (InvalidOperationException expected) {}

    // No caller alias remains for the queued buffers. A worker proxy
    // must keep each payload out of the pool until completion.
    Probe.Pressure();
    replacement = MemoryPool<byte>.Shared.Rent(65536);
    Probe.Fill(replacement.Memory, 77);
}
finally
{
    // Allow a slow cancellation or a failed assertion to report its error
    // rather than leaving shutdown waiting on the FIFO.
    deadline.Cancel();
    File.WriteAllText("hold.pipe", "go");
}
if (await held != "go") return 5;
await write;
await write;
if (await read != 65530) return 6;
try { await cancel; return 8; } catch (OperationCanceledException expected) {}
if (!early) throw new Exception("Cancellation stalled behind the blocked file worker.");
if (!Probe.Intact(replacement.Memory)) return 9;
if (input.Position != 65530 || output.Position != 65530 || skipped.Position != 0) return 10;
input.Flush(true);
output.Flush(true);
await skipped.WriteAsync(replacement.Memory.Slice(1, 2));
replacement.Dispose();
await output.DisposeAsync();
await output.DisposeAsync();
Console.WriteLine("leases drained");
return 0;

static class Probe
{
    public static Task WriteAndDispose(Stream stream)
    {
        using var owner = MemoryPool<byte>.Shared.Rent(65536);
        Memory<byte> data = owner.Memory;
        Fill(data, 42);
        return stream.WriteAsync(data.Slice(3, 65530));
    }

    public static Task<int> ReadAndDispose(Stream stream)
    {
        var owner = MemoryPool<byte>.Shared.Rent(65536);
        Memory<byte> data = owner.Memory.Slice(1, 65530);
        var pending = stream.ReadAsync(data);
        owner.Dispose();
        owner.Dispose();
        using var other = new MemoryStream();
        try { other.ReadAsync(data); throw new Exception("Stale read accepted."); }
        catch (ObjectDisposedException expected) {}
        try { other.WriteAsync(data); throw new Exception("Stale write accepted."); }
        catch (ObjectDisposedException expected) {}
        return pending;
    }

    public static Task CancelAndReturn(Stream stream, CancellationToken token)
    {
        var pool = ArrayPool<byte>.Shared;
        byte[] bytes = pool.Rent(65536);
        Fill(bytes, 43);
        var pending = stream.WriteAsync(bytes.AsMemory(2, 65530), token);
        pool.Return(bytes, true);
        return pending;
    }

    public static void Pressure()
    {
        for (int i = 0; i < 128; i++)
        {
            using var more = MemoryPool<byte>.Shared.Rent(65536);
            Fill(more.Memory, (byte)i);
        }
    }

    public static void Fill(Memory<byte> data, byte value) { data.Span.Fill(value); }
    public static bool Intact(ReadOnlyMemory<byte> data)
    {
        foreach (byte item in data.Span) if (item != 77) return false;
        return true;
    }
}"#;
    let dir = tempfile::tempdir().unwrap();
    for release in [false, true] {
        let app = build(dir.path(), program, release);
        // Stress collections bypass caching. Check the ordinary pool as well.
        for stress in [false, true] {
            let work = tempfile::tempdir().unwrap();
            let cwd = work.path();
            fs::write(cwd.join("input"), vec![18; 65530]).unwrap();
            assert!(
                Command::new("mkfifo")
                    .current_dir(cwd)
                    .arg("hold.pipe")
                    .status()
                    .unwrap()
                    .success()
            );
            success(run(&app, cwd, &[], "8", stress), "leases drained\n");
            assert!(fs::read(cwd.join("output")).unwrap() == vec![42; 65530]);
            assert_eq!(fs::read(cwd.join("skipped")).unwrap(), [77, 77]);
        }
    }
}
