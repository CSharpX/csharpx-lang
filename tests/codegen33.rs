//! Differential release tests for the worker call graph and span slice lowering.
use std::{fs, path::Path, process::Command};

fn run(root: &Path, inline: bool, bounds: bool, expected: &str) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["run", "Program.csxx", "--release"])
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_GC_STATS", "0")
        .env_remove("CSXX_GC_PROFILE")
        .env("CSXX_WORKERS", "3")
        .env("CSXX_INLINE", if inline { "1" } else { "0" })
        .env("CSXX_ARRAY_BOUNDS", if bounds { "1" } else { "0" })
        .output()
        .unwrap();
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{result:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout).replace("\r\n", "\n"),
        expected
    );
    fs::read_to_string(root.join("obj/Release/Program.ll")).unwrap()
}

fn function<'a>(ir: &'a str, marker: &str) -> &'a str {
    ir.split("define internal ")
        .skip(1)
        .find(|body| body.contains(marker))
        .expect("fixture function missing from IR")
}

#[test]
fn worker_exclusive_polling_uses_stable_addresses_but_shared_callees_do_not() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.Threading.Tasks;
int[] data = [2,3,4];
for (int j=0; j<5; j++) {
    var job = Task.Run(() => Work.Run(data));
    Console.WriteLine(Work.Caller(data[0]));
    Console.WriteLine(await job);
    try { await Task.Run(() => Work.Fault(data)); }
    catch (FormatException e) { Console.WriteLine(e.Message); }
    Console.WriteLine(Work.Caller(data[2]));
}
static class Work {
    public static int Caller(int count) { return Shared(count); }
    public static int Shared(int count) {
        int sum = 317;
        for (int i = 0; i < count; i++) sum += int.Parse("0" + i);
        return sum;
    }
    public static int Run(int[] data) {
        int sum = 731;
        for (int i = 0; i < data.Length; i++) {
            sum += int.Parse("0" + data[i]);
            sum += Shared(i);
        }
        return sum;
    }
    public static int Fault(int[] data) {
        if (Run(data) > 0) throw new FormatException("worker fault");
        return 0;
    }
}"#,
    )
    .unwrap();
    let expected = "318\n1692\nworker fault\n323\n".repeat(5);
    let old = run(dir.path(), false, true, &expected);
    assert!(!old.contains("call ptr @csxx_due_slot("));
    let ir = run(dir.path(), true, true, &expected);
    let local = function(&ir, "store i32 731,");
    assert!(local.contains("call ptr @csxx_due_slot()"));
    assert!(local.contains("call ptr @csxx_pending_slot()"));
    assert!(local.contains("load atomic i32"));
    assert!(
        local
            .lines()
            .any(|line| line.contains("getelementptr i8, ptr") && line.ends_with(", i64 64"))
    );
    let shared = function(&ir, "store i32 317,");
    assert!(shared.contains("load i32, ptr @csxx_gc_due"));
    assert!(shared.contains("load ptr, ptr @csxx_pending"));
    let coroutine = function(&ir, "presplitcoroutine");
    for body in [shared, coroutine] {
        assert!(!body.contains("call ptr @csxx_pending_slot("));
        assert!(!body.contains("call ptr @csxx_due_slot("));
    }
}

#[test]
fn private_worker_arrays_use_the_physical_payload_directly() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.Threading.Tasks;
Console.WriteLine(await Task.Run(() => Worker.Sum(5)));
static class Worker {
    public static int Sum(int count) {
        int sum = 491;
        var data = new int[count];
        for (int i = 0; i < data.Length; i++) {
            data[i] = int.Parse("0" + i);
            sum += data[i];
        }
        return sum;
    }
}"#,
    )
    .unwrap();
    run(dir.path(), true, false, "501\n");
    let ir = run(dir.path(), true, true, "501\n");
    let local = function(&ir, "store i32 491,");
    let offset = |value| {
        local.lines().any(|line| {
            line.contains("getelementptr i8, ptr") && line.ends_with(&format!(", i64 {value}"))
        })
    };
    assert!(offset(80));
    assert!(!offset(64));
    assert!(local.contains("call void @csxx_gc_collect("));
}

#[test]
fn slices_preserve_owner_offsets_failing_calls_and_argument_order() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
int[] data = [1,2,3,4,5];
Span<int> view = data.AsSpan(1,3);
var log = new Log();
var nested = view.Slice(log.Mark(1), log.Mark(2)).Slice(1);
nested[0] = 41;
Console.WriteLine(data[3]);
Console.WriteLine(nested.Length);
Console.WriteLine(log.Trace);
try { view.Slice(log.Mark(-1),log.Mark(0)); } catch (ArgumentOutOfRangeException) { Console.WriteLine(log.Trace); }
try { view.Slice(2, int.MaxValue); } catch (ArgumentOutOfRangeException) { Console.WriteLine("long"); }
try { view.Slice(int.MinValue); } catch (ArgumentOutOfRangeException) { Console.WriteLine("negative"); }
try { view.Slice(1, -1); } catch (ArgumentOutOfRangeException) { Console.WriteLine("count"); }
ReadOnlySpan<int> read = view;
Console.WriteLine(read.Slice(3).Length);
Console.WriteLine(read.Slice(3,0).Length);
Span<byte> local = stackalloc byte[2];
local.Slice(1)[0] = 8;
Console.WriteLine(local[1]);
sealed class Log {
    public int Trace;
    public int Mark(int n) { Trace = Trace * 10 + (n + 1); return n; }
}"#,
    )
    .unwrap();
    let expected = "41\n1\n23\n2301\nlong\nnegative\ncount\n0\n0\n8\n";
    for (inline, bounds) in [(false, true), (true, false)] {
        let ir = run(dir.path(), inline, bounds, expected);
        let main = function(&ir, "store i32 41,");
        assert!(!main.contains("icmp ule i32"));
    }
    let ir = run(dir.path(), true, true, expected);
    let main = function(&ir, "store i32 41,");
    assert!(main.contains("icmp ule i32"));
    assert!(main.contains("call %csxx.span @csxx."));
    assert!(main.contains("phi %csxx.span"));
    assert!(ir.contains(") cold noinline {"));
}

#[test]
fn sync_streams_keep_plain_byte_access_while_async_leases_stay_atomic() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.IO;
byte[] data = [1, 2, 3, 4];
using var stream = new MemoryStream();
stream.Write(data, 0, data.Length);
stream.Position = 0;
byte[] copy = new byte[4];
Console.WriteLine(stream.Read(copy, 0, copy.Length));
Span<byte> view = copy.AsSpan();
view.Slice(0, 2).CopyTo(view.Slice(2));
view.Slice(0, 1).Fill(9);
Console.WriteLine(copy[0] + copy[2] + copy[3]);"#,
    )
    .unwrap();
    let sync = run(dir.path(), true, true, "4\n12\n");
    assert!(!sync.contains("load atomic i8"));
    assert!(!sync.contains("call void @csxx_span_move("));
    assert!(!sync.contains("call void @csxx_span_fill("));

    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.IO;
using System.Threading.Tasks;
byte[] data = [1, 2, 3, 4];
using var stream = new MemoryStream();
await stream.WriteAsync(data, 0, data.Length);
stream.Position = 0;
byte[] copy = new byte[4];
Console.WriteLine(await stream.ReadAsync(copy, 0, copy.Length));
Helper.Edit(copy);
Console.WriteLine(copy[0] + copy[2] + copy[3]);
static class Helper {
    public static void Edit(byte[] copy) {
        Span<byte> view = copy.AsSpan();
        view.Slice(0, 2).CopyTo(view.Slice(2));
        view.Slice(0, 1).Fill(9);
    }
}"#,
    )
    .unwrap();
    let leased = run(dir.path(), true, true, "4\n12\n");
    assert!(leased.contains("load atomic i8"));
    assert!(leased.contains("call void @csxx_span_move("));
    assert!(leased.contains("call void @csxx_span_fill("));
}
