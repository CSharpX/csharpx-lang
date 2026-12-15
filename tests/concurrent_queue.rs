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
