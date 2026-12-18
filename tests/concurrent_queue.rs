//! Native queue storage, generic specialization, ownership and concurrency.
use std::{
    fs,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn run(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("Queue.csxx"), source).unwrap();
    for (flag, profile) in [(None, "Debug"), (Some("--release"), "Release")] {
        let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .args(["build", "Queue.csxx"])
            .args(flag)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        for (workers, stress) in [("1", "1"), ("4", "1"), ("8", "0")] {
            let binary = root.join(format!(
                "bin/{profile}/Queue{}",
                std::env::consts::EXE_SUFFIX
            ));
            let mut child = Command::new(binary)
                .current_dir(root)
                .env("CSXX_WORKERS", workers)
                .env("CSXX_GC_STRESS", stress)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(30);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("queue stalled in {profile}, workers={workers}, stress={stress}");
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
fn concurrent_access_survives_suspension_transfer_cancellation_and_detachment() {
    run(include_str!("native/queue.csxx"), "queues OK\n");
}

#[test]
fn queue_operations_match_roslyn() {
    run(
        include_str!("compatibility/match/concurrent_queue.csxx"),
        "True\n5000000000\n2\n5000000000\n-7\nFalse\n0\nTrue\nTrue\nitem\0🚀\nTrue\nTrue\n",
    );
}

#[test]
fn bounded_completion_and_capacity_match_roslyn() {
    run(
        include_str!("compatibility/match/bounded_queue.csxx"),
        "range\n-1\n2\nTrue\nFalse\n2\none\nTrue\nTrue\nFalse\nclosed\ntwo\nthree\nTrue\nFalse\ndisposed\none\n",
    );
}

#[test]
fn cooperative_retries_allow_a_single_worker_to_make_progress() {
    run(
        include_str!("../examples/BoundedQueue/Program.csxx"),
        "Processed 20 items, sum 210, capacity 4\n",
    );
}

#[test]
fn blocking_operators_match_roslyn() {
    run(
        include_str!("compatibility/match/blocking_wait.csxx"),
        "42\n",
    );
    run(
        include_str!("compatibility/match/blocking_cancellation.csxx"),
        "False\n0\nFalse\ncanceled read\ncanceled write\n42\ncompleted read\ncompleted write\nrange\ndisposed\n",
    );
}

#[test]
fn blocking_waits_wake_without_starving_other_workers() {
    run(include_str!("native/blocking_queue.csxx"), "blocking OK\n");
}

#[test]
fn bounded_queues_validate_disposal_and_reuse() {
    run(
        r#"using System;
using System.Collections.Concurrent;
try { new BlockingCollection<byte>(-1); return 1; }
catch (ArgumentOutOfRangeException error) {}
var maximum = new BlockingCollection<byte>(2147483647);
if (maximum.BoundedCapacity != 2147483647 || !maximum.TryAdd(255)) return 2;
if (!maximum.TryTake(out byte value) || value != 255) return 3;
if (maximum.TryTake(out value) || value != 0 || maximum.IsCompleted) return 4;
maximum.Dispose();
var work = new BlockingCollection<string>(1);
for (int i = 0; i < 128; i++)
{
    if (!work.TryAdd(null) || work.TryAdd("full")) return 5;
    if (!work.TryTake(out string text) || text != null) return 6;
}
if (!work.TryAdd("retained\0🚀")) return 7;
string[] copy = work.ToArray();
work.Dispose();
work.Dispose();
if (copy[0] != "retained\0🚀") return 8;
try { work.TryAdd("x"); return 9; }
catch (ObjectDisposedException error) {}
string old = "unchanged";
try { work.TryTake(out old); return 10; }
catch (ObjectDisposedException error) {}
if (old != "unchanged") return 11;
try { work.ToArray(); return 12; }
catch (ObjectDisposedException error) {}
try { work.CompleteAdding(); return 13; }
catch (ObjectDisposedException error) {}
try { Console.WriteLine(work.IsCompleted); return 14; }
catch (ObjectDisposedException error) {}
try { Console.WriteLine(work.IsAddingCompleted); return 15; }
catch (ObjectDisposedException error) {}
try { Console.WriteLine(work.BoundedCapacity); return 16; }
catch (ObjectDisposedException error) {}
BlockingCollection<int> missing = null;
try { Console.WriteLine(missing.Count); return 17; }
catch (NullReferenceException error) {}
Console.WriteLine("bounded OK");
return 0;
"#,
        "bounded OK\n",
    );
}

#[test]
fn scalar_widths_and_text_snapshots_work_without_the_task_runtime() {
    run(
        r#"using System;
using System.Collections.Concurrent;
var bytes = new ConcurrentQueue<byte>();
for (int i = 0; i < 260; ++i) bytes.Enqueue((byte)i);
for (int i = 0; i < 53; ++i)
{
    if (!bytes.TryDequeue(out var current) || current != i) return 1;
}
var values = bytes.ToArray();
bytes.Clear();
if (values.Length != 207 || !bytes.IsEmpty) return 2;
for (int i = 0; i < values.Length; ++i) if (values[i] != (byte)(i + 53)) return 3;
var flags = new ConcurrentQueue<bool>();
flags.Enqueue(true);
flags.Enqueue(false);
if (!flags.ToArray()[0] || flags.ToArray()[1]) return 4;
if (!flags.TryDequeue(out var enabled) || !enabled) return 5;
if (!flags.TryDequeue(out enabled) || enabled) return 6;
var wide = new ConcurrentQueue<Limit>();
wide.Enqueue(Limit.Max);
if (!wide.TryPeek(out var item) || item != Limit.Max || wide.ToArray()[0] != item) return 7;
var tiny = new ConcurrentQueue<float>();
tiny.Enqueue(0.25f);
if (tiny.ToArray()[0] != 0.25f || !tiny.TryDequeue(out float x) || x != 0.25f) return 8;
var samples = new ConcurrentQueue<double>();
samples.Enqueue(-13.5);
if (!samples.TryDequeue(out var last) || last != -13.5) return 9;
var text = new ConcurrentQueue<string>();
for (int i = 0; i < 300; ++i) text.Enqueue("🚀\0" + i);
var names = text.ToArray();
text.Clear();
for (int i = 0; i < 300; i++) if (names[i] != "🚀\0" + i) return 10;
var empty = text.ToArray();
if (empty.Length != 0 || text.TryPeek(out string absent) || absent != null) return 11;
ConcurrentQueue<long> missing = null;
try { Console.WriteLine(missing.Count); return 12; }
catch (NullReferenceException error) {}
try { Console.WriteLine(missing.IsEmpty); return 13; }
catch (NullReferenceException error) {}
try { missing.Enqueue(1); return 14; }
catch (NullReferenceException error) {}
Console.WriteLine("standalone OK");
return 0;
enum Limit : long { Max = 9223372036854775807L }
"#,
        "standalone OK\n",
    );
}

#[test]
fn reject_unshareable_items_incompatible_outputs_and_mutated_handles() {
    let dir = tempfile::tempdir().unwrap();
    for (code, expected) in [
        ("var q = new BlockingCollection<int[]>(1);", "CSXX2027"),
        (
            "var q = new BlockingCollection<int>(1); q.GetConsumingEnumerable();",
            "CSXX2008",
        ),
        (
            "var q = new BlockingCollection<int>(1); q.Add(true);",
            "CSXX2003",
        ),
        (
            "var q = new BlockingCollection<int>(); q.TryTake(out int value, true);",
            "CSXX2003",
        ),
        (
            "var q = new BlockingCollection<int>(); q.TryAdd(1, 10, 20);",
            "CSXX2003",
        ),
        (
            "var q = new BlockingCollection<int>(); q.BoundedCapacity = 5;",
            "CSXX2010",
        ),
        (
            "var q = new BlockingCollection<int>(); q.IsCompleted = true;",
            "CSXX2010",
        ),
        (
            "var q = new BlockingCollection<int>(); q.TryTake(out long value);",
            "CSXX2021",
        ),
        (
            "var q = new BlockingCollection<int>(); Task.Run(() => q.Dispose()); q = null;",
            "CSXX2027",
        ),
        ("var q = new ConcurrentQueue<int[]>();", "CSXX2027"),
        ("var q = new ConcurrentQueue<Task>();", "CSXX2027"),
        (
            "var q = new ConcurrentQueue<Box>(); class Box {}",
            "CSXX2027",
        ),
        (
            "var q = new ConcurrentQueue<Payload>(); struct Payload { public int Value; }",
            "CSXX2027",
        ),
        (
            "var q = new ConcurrentQueue<int>(); q.TryPeek(out long value);",
            "CSXX2021",
        ),
        (
            "var q = new ConcurrentQueue<int>(); q.Enqueue(\"x\");",
            "CSXX2003",
        ),
        (
            "var q = new ConcurrentQueue<int>(); q.Count = 0;",
            "CSXX2010",
        ),
        (
            "var q = new ConcurrentQueue<int>(); q.IsEmpty = true;",
            "CSXX2010",
        ),
        (
            "var q = new ConcurrentQueue<int>(); Task.Run(() => q.Clear()); q = null;",
            "CSXX2027",
        ),
        (
            "var q = new ConcurrentQueue<int>(); Task.Run(() => q = new ConcurrentQueue<int>());",
            "CSXX2027",
        ),
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!("using System.Threading.Tasks;\nusing System.Collections.Concurrent;\n{code}"),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains(expected) && error.contains("Bad.csxx:3:"),
            "{code}: {error}"
        );
    }
}

#[test]
fn wrapped_string_blocks_keep_snapshot_order_through_growth_and_clear() {
    run(
        r#"using System;
using System.Collections.Concurrent;
var queue = new ConcurrentQueue<string>();
for (int i = 0; i < 64; i++) queue.Enqueue("item-" + i);
for (int i = 0; i < 157; i++) {
    if (!queue.TryPeek(out var first) || first != "item-" + i) return 1;
    if (!queue.TryDequeue(out var next) || first != next) return 2;
    queue.Enqueue("item-" + (64 + i));
}
for (int i = 221; i < 366; i++) queue.Enqueue("item-" + i);
var copy = queue.ToArray();
if (copy.Length != 209) return 3;
for (int i = 157; i < 293; i++) {
    if (!queue.TryDequeue(out var item) || item != "item-" + i) return 4;
}
queue.Clear();
if (!queue.IsEmpty) return 5;
for (int i = 0; i < copy.Length; i++) {
    if (copy[i] != "item-" + (i + 157)) return 6;
}
Console.WriteLine("wrapped");
return 0;"#,
        "wrapped\n",
    );
}
