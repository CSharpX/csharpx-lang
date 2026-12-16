//! Persistent byte ranges, scoped borrows and pool lifetime regressions.
use serde_json::Value;
use std::{fs, process::Command};

fn run(source: &str, expected: &str, release: bool, stress: bool) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let profile = root.join("heap.json");
    fs::write(root.join("Program.csxx"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["run", "Program.csxx"])
        .args(release.then_some("--release"))
        .env("CSXX_GC_STRESS", if stress { "1" } else { "0" })
        .env("CSXX_GC_STATS", "0")
        .env("CSXX_WORKERS", "4")
        .env("CSXX_GC_PROFILE", &profile)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        expected
    );
    serde_json::from_slice(&fs::read(profile).unwrap()).unwrap()
}

macro_rules! shared {
    ($name:ident) => {
        #[test]
        fn $name() {
            let manifest: Value =
                serde_json::from_str(include_str!("compatibility/cases.json")).unwrap();
            for release in [false, true] {
                run(
                    include_str!(concat!("compatibility/match/", stringify!($name), ".csxx")),
                    manifest["match"][stringify!($name)]["stdout"]
                        .as_str()
                        .unwrap(),
                    release,
                    true,
                );
            }
        }
    };
}

shared!(memory_views);
shared!(memory_copy);
shared!(memory_bounds);
shared!(memory_storage);
shared!(memory_async);
shared!(memory_pool);
shared!(memory_overloads);

#[test]
fn roots_survive_storage_in_arrays_fields_arguments_and_suspended_frames() {
    let source = r#"using System;
using System.Threading.Tasks;

var box = new Box();
box.Buffer = Probe.Create(10).Slice(1);
ReadOnlyMemory<byte>[] saved = new ReadOnlyMemory<byte>[1];
saved[0] = Probe.Create(20).Slice(1);
var local = Probe.Create(30).Slice(1);
int errors = Probe.Pressure();
await Task.Delay(2);
errors += Probe.Pressure();
Console.WriteLine(Probe.Read(box.Buffer, errors));
Console.WriteLine(Probe.Read(saved[0], Probe.Pressure()));
Console.WriteLine(Probe.Read(local, Probe.Pressure()));
Console.WriteLine(Probe.Read(Probe.Create(40).Slice(1), Probe.Pressure()));

class Box { public Memory<byte> Buffer; }

static class Probe
{
    public static Memory<byte> Create(int marker)
    {
        byte[] data = new byte[65536];
        data[65535] = (byte)marker;
        return data.AsMemory(65534, 2);
    }
    public static int Read(ReadOnlyMemory<byte> value, int extra) => value.Span[0] + extra;
    public static int Pressure()
    {
        int result = 0;
        for (int i = 0; i < 32; ++i)
        {
            byte[] trash = new byte[65536];
            result += trash[0];
        }
        return result;
    }
}"#;
    for release in [false, true] {
        let stats = &run(source, "10\n20\n30\n40\n", release, true)["totals"];
        assert!(stats["collections"].as_u64().unwrap() > 1, "{stats}");
        assert!(
            stats["reclaimed_bytes"].as_u64().unwrap() >= 65536,
            "{stats}"
        );
    }
}

#[test]
fn slicing_borrowing_and_copying_have_constant_allocation_counts() {
    let source = r#"using System;
byte[] bytes = [7, 8, 9, 10];
Memory<byte> writable = bytes;
ReadOnlyMemory<byte> first = writable.Slice(0, 2);
for (int i = 0; i < ITERATIONS; ++i)
{
    first.CopyTo(writable.Slice(2));
    writable.Span[0] = writable.Span[2];
}
Console.WriteLine($"{bytes[2]} {bytes[3]}");
"#;
    let once = run(&source.replace("ITERATIONS", "1"), "7 8\n", true, true);
    let many = run(&source.replace("ITERATIONS", "4096"), "7 8\n", true, true);
    for key in ["alloc_count", "allocated_bytes"] {
        assert_eq!(
            once["totals"][key].as_u64().unwrap(),
            many["totals"][key].as_u64().unwrap(),
            "{key}"
        );
    }
}

#[test]
fn return_blocks_new_borrows_and_does_not_recycle_live_span_storage() {
    let source = r#"using System;
using System.Buffers;

var pool = ArrayPool<byte>.Shared;
byte[] first = pool.Rent(65536);
first[0] = 42;
var previous = first.AsSpan(0, 1);
var old = first.AsMemory(0, 1);
pool.Return(first, true);
int rejected = 0;
try { pool.Return(first); } catch (ObjectDisposedException) { rejected++; }
try { first.AsMemory(); } catch (ObjectDisposedException) { rejected++; }
try { first.AsSpan(); } catch (ObjectDisposedException) { rejected++; }
try { first[0] = 13; } catch (ObjectDisposedException) { rejected++; }
try { old.ToArray(); } catch (ObjectDisposedException) { rejected++; }
first = null;
old = default;
// Only the span keeps the retired allocation alive.
for (int i = 0; i < 128; i++) {
    byte[] other = pool.Rent(65536);
    other[0] = 99;
    pool.Return(other, true);
}
Console.WriteLine($"{rejected} {previous[0]}");
"#;
    for stress in [false, true] {
        let stats = run(source, "5 42\n", true, stress);
        assert!(stats["totals"]["collections"].as_u64().unwrap() > 1);
        // Stress mode deliberately disables the native cache.
        if !stress {
            assert!(stats["byte_pool"]["hit_bytes"].as_u64().unwrap() >= 65536);
        }
    }
}

#[test]
fn owners_are_idempotent_and_reject_stale_memory_even_on_exceptional_disposal() {
    let source = r#"using System;
using System.Buffers;

var pool = MemoryPool<byte>.Shared;
var owner = pool.Rent();
IMemoryOwner<byte> alias = owner;
var first = owner.Memory.Slice(0, 1);
owner.Dispose();
alias.Dispose();
int rejected = 0;
try { Console.WriteLine(alias.Memory.Length); } catch (ObjectDisposedException) { rejected++; }
try { first.Span.Clear(); } catch (ObjectDisposedException) { rejected++; }
ReadOnlyMemory<byte> escaped = default;
try {
    using var scoped = pool.Rent(17);
    escaped = scoped.Memory.Slice(1, 16);
    throw new Exception("unwind");
} catch (Exception) {}
try { escaped.ToArray(); } catch (ObjectDisposedException) { rejected++; }
using var next = pool.Rent(-1);
Console.WriteLine($"{rejected} {next.Memory.Length > 0}");
"#;
    for release in [false, true] {
        let stats = run(source, "3 True\n", release, true);
        assert_eq!(stats["byte_pool"]["return_count"], 3);
    }
}

#[test]
fn faults_and_cancellation_after_await_release_scoped_owners() {
    let source = r#"using System;
using System.Buffers;
using System.Threading;
using System.Threading.Tasks;

var pool = MemoryPool<byte>.Shared;
var stop = new CancellationTokenSource();
ReadOnlyMemory<byte> escaped = default;
int rejected = 0;
try {
    using var scoped = pool.Rent(17);
    escaped = scoped.Memory.Slice(1, 16);
    await Task.Delay(1);
    throw new Exception("unwind");
} catch (Exception) {}
try { escaped.ToArray(); } catch (ObjectDisposedException) { rejected++; }
try {
    using var pending = pool.Rent(17);
    escaped = pending.Memory.Slice(1, 16);
    await Task.Delay(1);
    stop.Cancel();
    await Task.Delay(50, stop.Token);
} catch (OperationCanceledException) { rejected++; }
try { escaped.ToArray(); } catch (ObjectDisposedException) { rejected++; }
Console.WriteLine(rejected);
"#;
    for release in [false, true] {
        let stats = run(source, "3\n", release, true);
        assert_eq!(stats["byte_pool"]["rent_count"], 2);
        assert_eq!(stats["byte_pool"]["return_count"], 2);
    }
}

#[test]
fn pool_arguments_are_checked_before_return_or_allocation() {
    let source = r#"using System;
using System.Buffers;

var pool = ArrayPool<byte>.Shared;
int rejected = 0;
try { pool.Rent(-1); } catch (ArgumentOutOfRangeException) { rejected++; }
try { pool.Return(null); } catch (ArgumentNullException) { rejected++; }
try { pool.Return(new byte[16]); } catch (ArgumentException) { rejected++; }
try { MemoryPool<byte>.Shared.Rent(-2); } catch (ArgumentOutOfRangeException) { rejected++; }
byte[] empty = pool.Rent(0);
Console.WriteLine($"{rejected} {empty.AsMemory(0, 0).IsEmpty}");
pool.Return(empty);
byte[] large = pool.Rent(1048577);
large[1048576] = 42;
Console.WriteLine(large[1048576]);
pool.Return(large);
"#;
    run(source, "4 True\n42\n", true, true);
}

#[test]
fn worker_local_owners_remain_distinct_across_suspensions() {
    let source = r#"using System;
using System.Buffers;
using System.Threading.Tasks;

for (int round = 0; round < 16; round++)
{
    Task<int>[] jobs = new Task<int>[16];
    for (int i = 0; i < jobs.Length; i++) jobs[i] = Probe.Run(round * 16 + i);
    var values = await Task.WhenAll(jobs);
    for (int i = 0; i < values.Length; i++)
        if (values[i] != round * 16 + i) throw new Exception("The pool reused an active owner.");
}
Console.WriteLine("OK");

static class Probe
{
    public static async Task<int> Run(int seed)
    {
        using var owner = MemoryPool<byte>.Shared.Rent(65536);
        Memory<byte> memory = owner.Memory.Slice(7, 1024);
        Fill(memory, (byte)seed);
        await Task.Delay(1);
        return Read(memory);
    }
    private static void Fill(Memory<byte> data, byte value) => data.Span.Fill(value);
    private static int Read(ReadOnlyMemory<byte> data)
    {
        var view = data.Span;
        byte marker = view[0];
        foreach (byte b in view)
            if (b != marker) return -1;
        return marker;
    }
}"#;
    for stress in [false, true] {
        let stats = run(source, "OK\n", true, stress);
        assert_eq!(stats["byte_pool"]["rent_count"], 256);
        assert_eq!(stats["byte_pool"]["return_count"], 256);
    }
}

fn reject(source: &str, code: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["check", "Program.csxx"])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && error.contains(&format!("error {code}:")),
        "Expected {code} for {source}\nGot {output:?}"
    );
    assert!(!dir.path().join("obj").exists());
}

#[test]
fn shared_diagnostics_reject_escaping_spans_and_read_only_writes() {
    let manifest: Value = serde_json::from_str(include_str!("compatibility/cases.json")).unwrap();
    for (name, item) in manifest["reject"].as_object().unwrap() {
        if name.starts_with("memory_") {
            let source = fs::read_to_string(format!(
                "{}/tests/compatibility/reject/{name}.csxx",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap();
            reject(&source, item["csxx"].as_str().unwrap());
        }
    }
}

#[test]
fn byte_memory_and_pool_specializations_are_closed() {
    for ty in [
        "Memory<int>",
        "ReadOnlyMemory<string>",
        "ArrayPool<int>",
        "MemoryPool<int>",
        "IMemoryOwner<string>",
    ] {
        reject(
            &format!("using System;\nusing System.Buffers;\n{ty} invalid = default;"),
            "CSXX2030",
        );
    }
    reject(
        "using System; Memory<Byte> m = default; Console.WriteLine(m.Length); struct Byte {}",
        "CSXX2030",
    );
}

#[test]
fn hidden_fields_and_pool_handles_cannot_be_forged() {
    for (code, cases) in [
        (
            "CSXX2030",
            &[
                "var owner = new IMemoryOwner<byte>(new byte[8]);",
                "var x = new Memory<byte> { Count = 99 };",
                "var x = new ReadOnlyMemory<byte> { Owner = new byte[8] };",
                "Memory<byte> m = default; m.Owner = new byte[8];",
                "Memory<byte> m = default; m.Length = 8;",
                "var o = MemoryPool<byte>.Shared.Rent(); o.Memory.Start = 3;",
            ][..],
        ),
        (
            "CSXX2008",
            &[
                "var p = new MemoryPool<byte>();",
                "var p = new ArrayPool<byte>();",
                "var x = MemoryOps.Wrap(new byte[2]);",
            ][..],
        ),
        (
            "CSXX2003",
            &[
                "var x = Memory<byte>.Shared;",
                "var x = IMemoryOwner<byte>.Shared;",
                "var x = ArrayPool<byte>.Empty;",
                "ReadOnlyMemory<byte> data = default; data.CopyTo(data);",
                "Span<byte> stack = stackalloc byte[1]; var x = new Memory<byte>(stack);",
            ][..],
        ),
        (
            "CSXX2010",
            &[
                "ArrayPool<byte>.Shared = null;",
                "var o = MemoryPool<byte>.Shared.Rent(); o.Memory = default;",
                "Memory<byte> data = default; var invalid = data[0];",
            ][..],
        ),
        (
            "CSXX2027",
            &[
                "Memory<byte> m = new byte[3]; var job = Task.Run(() => m.Length);",
                "var o = MemoryPool<byte>.Shared.Rent(); var job = Task.Run(() => o.Memory.Length);",
            ][..],
        ),
        (
            "CSXX2024",
            &["var job = Task.Run(() => new Memory<byte>(new byte[1]));"][..],
        ),
    ] {
        for case in cases {
            reject(
                &format!(
                    "using System; using System.Buffers; using System.Threading.Tasks;\n{case}"
                ),
                code,
            );
        }
    }
    reject(
        "byte[] a = [1]; System.Memory<byte> m = a.AsMemory();",
        "CSXX2030",
    );
}

#[test]
fn user_memory_types_and_system_pools_preserve_distinct_identities() {
    let source = r#"using System;
using System.Buffers;

var local = new Memory<int> { Own = 42 };
System.Memory<System.Byte> data = new byte[8];
var m = MemoryPool<byte>.Shared;
var p = ArrayPool<byte>.Shared;
Console.WriteLine(local.Own + data.Length);
Console.WriteLine(m == MemoryPool<byte>.Shared);
Console.WriteLine(p == ArrayPool<byte>.Shared);

struct Memory<T> { public T Own; }
"#;
    run(source, "50\nTrue\nTrue\n", true, true);
}

#[test]
fn wrapped_streams_validate_each_new_access_and_can_still_close() {
    let source = r#"using System;
using System.Buffers;
using System.IO;

var pool = ArrayPool<byte>.Shared;
byte[] data = pool.Rent(32);
data.AsSpan().Fill(42);
var wrapped = new MemoryStream(data);
using var other = new MemoryStream(new byte[32]);
using var file = File.Create("target.bin");
byte[] scratch = [0];
pool.Return(data, true);
int rejected = 0;
try { wrapped.ToArray(); } catch (ObjectDisposedException) { rejected++; }
try { wrapped.ReadByte(); } catch (ObjectDisposedException) { rejected++; }
try { wrapped.WriteByte(11); } catch (ObjectDisposedException) { rejected++; }
try { await wrapped.ReadAsync(scratch.AsMemory()); } catch (ObjectDisposedException) { rejected++; }
try { await wrapped.WriteAsync(scratch.AsMemory()); } catch (ObjectDisposedException) { rejected++; }
try { await wrapped.CopyToAsync(file); } catch (ObjectDisposedException) { rejected++; }
try { await file.CopyToAsync(wrapped); } catch (ObjectDisposedException) { rejected++; }
try { other.CopyTo(wrapped); } catch (ObjectDisposedException) { rejected++; }
Console.WriteLine($"{rejected} {other.Position} {file.Length} {scratch[0]}");
await wrapped.DisposeAsync();
wrapped.Dispose();
try { wrapped.ToArray(); } catch (ObjectDisposedException) { rejected++; }
other.Dispose();
Console.WriteLine($"{rejected} {other.ToArray().Length}");
"#;
    for release in [false, true] {
        run(source, "8 0 0 0\n9 32\n", release, true);
    }
}
