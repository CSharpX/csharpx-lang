//! Suspendable channel operations, worker handoff and native ownership.
use std::{
    fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn run(source: &str, expected: &str, max_jobs: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("ChannelTest.csxx"), source).unwrap();
    for (flag, profile) in [(None, "Debug"), (Some("--release"), "Release")] {
        let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .args(["build", "ChannelTest.csxx"])
            .args(flag)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        for (workers, stress) in [("1", "1"), ("4", "1"), ("8", "0")] {
            let binary = root.join(format!(
                "bin/{profile}/ChannelTest{}",
                std::env::consts::EXE_SUFFIX
            ));
            let mut child = Command::new(binary)
                .current_dir(root)
                .env("CSXX_WORKERS", workers)
                .env("CSXX_GC_STRESS", stress)
                .env("CSXX_MAX_JOBS", max_jobs)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("channel stalled in {profile}, workers={workers}, stress={stress}");
                }
                thread::sleep(Duration::from_millis(10));
            }
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{profile}, workers={workers}, stress={stress}: {output:?}"
            );
            assert_eq!(
                String::from_utf8(output.stdout)
                    .unwrap()
                    .replace("\r\n", "\n"),
                expected
            );
        }
    }
}

#[test]
fn fifo_handoff_cancellation_and_shutdown_survive_contention() {
    run(
        include_str!("native/channels.csxx"),
        "channels OK\n",
        "65536",
    );
}

#[test]
fn reads_and_writes_match_roslyn() {
    run(
        include_str!("compatibility/match/channels.csxx"),
        "range\nTrue\nTrue\nTrue\nFalse\nfirst\n1\nFalse\nfirst\nTrue\nFalse\nFalse\nFalse\nnext\nTrue\nFalse\nclosed\n0\n11\n11\n22\ncancel\n5000000000\n",
        "1",
    );
}

#[test]
fn a_blocked_producer_can_use_the_only_worker_and_job_slot() {
    run(
        include_str!("../examples/Channels/Program.csxx"),
        "Processed 1000 items, sum 500500\n",
        "1",
    );
}

#[test]
fn closure_preserves_admitted_data_and_rejects_waiting_writers() {
    run(
        r#"using System;
using System.Threading;
using System.Threading.Tasks;
using System.Threading.Channels;

var c = Channel.CreateBounded<string>(1);
var reader = c.Reader;
var writer = c.Writer;
await writer.WriteAsync("stored");
var pending = writer.WriteAsync("never");
var writable = writer.WaitToWriteAsync();
var completion = reader.Completion;
writer.Complete();
if (await writable || completion.IsCompleted || writer.TryWrite("no")) return 1;
try { writer.Complete(); return 2; } catch (InvalidOperationException error) {}
try { await pending; return 3; } catch (ChannelClosedException error) {}
try { await writer.WriteAsync("x"); return 4; } catch (ChannelClosedException error) {}
if (!await reader.WaitToReadAsync() || await reader.ReadAsync() != "stored") return 5;
await completion;
if (reader.TryRead(out var missing) || missing != null) return 6;
try { await reader.ReadAsync(); return 7; } catch (ChannelClosedException error) {}
var stop = new CancellationTokenSource();
stop.Cancel();
try { await reader.ReadAsync(stop.Token); return 8; } catch (OperationCanceledException error) {}
try { await writer.WriteAsync("x", stop.Token); return 9; } catch (OperationCanceledException error) {}
try { reader.ReadAsync(null); return 10; } catch (ArgumentNullException error) {}
try { writer.WaitToWriteAsync(null); return 11; } catch (ArgumentNullException error) {}
ChannelReader<int> nil = null;
try { Console.WriteLine(nil.Completion.IsCompleted); return 12; } catch (NullReferenceException error) {}
Console.WriteLine("closed OK");
return 0;"#,
        "closed OK\n",
        "1",
    );
}

#[test]
fn rendezvous_transfer_has_no_buffer_and_observers_do_not_reserve_items() {
    run(
        r#"using System;
using System.Threading;
using System.Threading.Channels;
var c = Channel.CreateBounded<string>(0);
var token = new CancellationTokenSource();
if (c.Writer.TryWrite("no")) return 1;
var peek1 = c.Reader.WaitToReadAsync();
var peek2 = c.Reader.WaitToReadAsync();
var w1 = c.Writer.WriteAsync("skipped", token.Token);
var w2 = c.Writer.WriteAsync("next\0🚀");
if (!await peek1 || !await peek2 || !await c.Reader.WaitToReadAsync()) return 2;
if (!c.Reader.TryPeek(out var peek) || peek != "skipped" || w1.IsCompleted) return 3;
token.Cancel();
try { await w1; return 4; } catch (OperationCanceledException error) {}
if (!c.Reader.TryPeek(out peek) || peek != "next\0🚀" || w2.IsCompleted) return 5;
if (c.Reader.Count != 0 || await c.Reader.ReadAsync() != peek) return 6;
await w2;
var readable = c.Reader.WaitToReadAsync();
var writeable = c.Writer.WaitToWriteAsync();
var read = c.Reader.ReadAsync();
if (!await writeable || !await c.Writer.WaitToWriteAsync()) return 7;
if (!c.Writer.TryWrite(null) || await read != null || readable.IsCompleted) return 8;
c.Writer.Complete();
if (await readable || await c.Writer.WaitToWriteAsync()) return 9;
var transient = Channel.CreateBounded<double>(0);
var lost = transient.Writer.WriteAsync(1.5);
transient.Writer.Complete();
try { await lost; return 10; } catch (ChannelClosedException error) {}
Console.WriteLine("rendezvous OK");
return 0;"#,
        "rendezvous OK\n",
        "1",
    );
}

#[test]
fn unbounded_fifo_preserves_scalar_widths_and_full_blocks() {
    run(
        r#"using System;
using System.Threading.Channels;
var wide = Channel.CreateUnbounded<Limit>();
var wait = wide.Reader.ReadAsync();
await wide.Writer.WriteAsync(Limit.Max);
if (await wait != Limit.Max) return 1;
var flags = Channel.CreateUnbounded<bool>();
if (!flags.Writer.TryWrite(true) || !await flags.Reader.ReadAsync()) return 2;
var small = Channel.CreateUnbounded<byte>();
for (int i = 0; i < 400; i++) await small.Writer.WriteAsync((byte)i);
if (small.Reader.Count != 400) return 3;
small.Writer.Complete();
for (int i = 0; i < 400; i++) if (await small.Reader.ReadAsync() != (byte)i) return 4;
await small.Reader.Completion;
var real = Channel.CreateUnbounded<float>();
await real.Writer.WriteAsync(1.25f);
if (!real.Reader.TryRead(out float x) || x != 1.25f) return 5;
Console.WriteLine("scalars OK");
return 0;
enum Limit : long { Max = 9223372036854775807L }"#,
        "scalars OK\n",
        "1",
    );
}

#[test]
fn abandoned_observations_are_reaped_and_transfer_admission_is_bounded() {
    run(
        r#"using System;
using System.Threading;
using System.Threading.Channels;

// Over a full waiter budget of unobserved readiness tasks must be
// recoverable, even when no peer ever writes to this channel.
var idle = Channel.CreateBounded<int>(1);
for (int n = 0; n < 70000; n++) idle.Reader.WaitToReadAsync();
idle.Writer.Complete();

var c = Channel.CreateBounded<int>(0);
var stop = new CancellationTokenSource();
for (int n = 0; n < 65536; n++) c.Writer.WriteAsync(n, stop.Token);
try { c.Writer.WriteAsync(65536); return 1; }
catch (InvalidOperationException full) {}
// A matching read can always progress. Cancellation removes all other
// writers and releases their token references before the next transfer.
if (await c.Reader.ReadAsync() != 0) return 2;
stop.Cancel();
if (c.Reader.TryPeek(out var head)) return 3;
var read = c.Reader.ReadAsync();
await c.Writer.WriteAsync(42);
if (await read != 42) return 4;
c.Writer.Complete();
await c.Reader.Completion;
Console.WriteLine("budget OK");
return 0;"#,
        "budget OK\n",
        "1",
    );
}

#[test]
fn channel_diagnostics_refer_to_the_user_source() {
    let dir = tempfile::tempdir().unwrap();
    for (code, expected) in [
        ("var q = Channel.CreateBounded<int[]>(1);", "CSXX2027"),
        ("var q = Channel.CreateUnbounded<Task>();", "CSXX2027"),
        (
            "var q = Channel.CreateUnbounded<Box>(); class Box {}",
            "CSXX2027",
        ),
        ("var q = Channel.CreateBounded(1);", "CSXX2014"),
        ("var q = Channel.CreateBounded<int, long>(1);", "CSXX2014"),
        (
            "var q = System.Threading.Channels.ChannelFactory.CreateBounded<int>(1);",
            "CSXX2014",
        ),
        ("var q = new Channel<int>(1);", "CSXX2017"),
        ("var q = new ChannelReader<int>(1);", "CSXX2017"),
        (
            "var q = Channel.CreateUnbounded<byte>(); q.Reader = null;",
            "CSXX2017",
        ),
        (
            "var q = Channel.CreateUnbounded<int>(); q.Reader.Count = 0;",
            "CSXX2010",
        ),
        (
            "var q = Channel.CreateUnbounded<int>(); q.Reader.TryRead(out long n);",
            "CSXX2021",
        ),
        (
            "var q = Channel.CreateBounded<int>(1); q.Writer.WriteAsync(\"bad\");",
            "CSXX2003",
        ),
        (
            "var q = Channel.CreateBounded<int>(1); q.Reader.TryWrite(2);",
            "CSXX2008",
        ),
        (
            "var q = Channel.CreateBounded<int>(1); q.Reader.ReadAllAsync();",
            "CSXX2008",
        ),
        (
            "var q = Channel.CreateBounded<int>(1); q.Writer.Complete(new Exception());",
            "CSXX2008",
        ),
        (
            "var q = Channel.CreateUnbounded<int>(); Task.Run(() => q.Writer.Complete()); q = null;",
            "CSXX2027",
        ),
    ] {
        fs::write(dir.path().join("Bad.csxx"),
            format!("using System; using System.Threading.Tasks; using System.Threading.Channels;\n{code}")).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains(expected) && error.contains("Bad.csxx:2:"),
            "{code}: {error}"
        );
    }
}

#[test]
fn removed_text_survives_immediate_slot_refill_and_rendezvous() {
    run(
        r#"using System;
using System.Threading.Channels;
using System.Threading.Tasks;
for (int width = 0; width <= 1; width++) {
    var pipe = Channel.CreateBounded<string>(width);
    for (int n = 0; n < 128; n++) {
        if (width == 1 && !pipe.Writer.TryWrite("old")) return 1;
        string payload = "a\0★-" + n;
        var pending = pipe.Writer.WriteAsync(payload);
        if (pending.IsCompleted) return 2;
        if (width == 1 && await pipe.Reader.ReadAsync() != "old") return 3;
        if (!pipe.Reader.TryPeek(out var head) || head != payload) return 4;
        if ((n & 1) == 0) {
            if (await pipe.Reader.ReadAsync() != payload) return 5;
        } else {
            if (!pipe.Reader.TryRead(out var value) || value != payload) return 6;
        }
        await pending;
        if (head != payload) return 7;
    }
    pipe.Writer.Complete();
    await pipe.Reader.Completion;
}
Console.WriteLine("transferred");
return 0;"#,
        "transferred\n",
        "64",
    );
}
