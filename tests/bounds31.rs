//! Exercise release lowering with the optimization both enabled and
//! disabled on the same source path. This also covers cache invalidation.
use std::{fs, path::Path, process::Command};

fn run(root: &Path, enabled: bool, expected: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .env("CSXX_ARRAY_BOUNDS", if enabled { "1" } else { "0" })
        .env("CSXX_WORKERS", "2")
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_GC_STATS", "0")
        .env_remove("CSXX_GC_PROFILE")
        .args(["run", "Program.csxx", "--release"])
        .output()
        .unwrap();
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"),
        expected
    );
    fs::read_to_string(root.join("obj/Release/Program.ll")).unwrap()
}

fn differential(source: &str, expected: &str) -> String {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("Program.csxx"), source).unwrap();
    let old = run(root.path(), false, expected);
    assert!(!old.contains("call ptr @csxx_index_data("));
    run(root.path(), true, expected)
}

#[test]
fn counted_loops_use_guarded_data_and_have_no_per_element_index_comparison() {
    let ir = differential(
        r#"using System;
int[] a = [1,2,3,4];
for (int i = 0; i < a.Length; i++) {
    if (i == 1) continue;
    a[i] += a[i];
}
Console.WriteLine(Probe.Sum(a));
Console.WriteLine(Probe.Sum(new int[0]));
static class Probe {
    public static int Sum(int[] a) {
        int sum = 0;
        for (int i = 0; i < a.Length; i = i + 1) sum += a[i];
        return sum;
    }
}"#,
        "18\n0\n",
    );
    assert_eq!(ir.matches("call ptr @csxx_index_data(").count(), 2);
    assert!(!ir.contains("icmp ult i32"));
    assert!(!ir.contains("call i32 @csxx_length("));
    assert!(ir.contains("getelementptr i32, ptr"));
    assert!(
        ir.contains("call ptr @csxx_at("),
        "the checked fallback is mandatory"
    );
}

#[test]
fn changing_slots_or_invalid_steps_never_license_an_unchecked_access() {
    let ir = differential(
        r#"using System;
int[] a = [7, 9];
int failures = 0;
try { for (int i = -1; i < a.Length; i++) a[i] = 41; } catch (IndexOutOfRangeException) { failures++; }
try { for (int i = 0; i <= a.Length; i++) a[i] += 1; } catch (IndexOutOfRangeException) { failures++; }
try { for (int i = 0; i < a.Length; i++) a[i + 1] = 4; } catch (IndexOutOfRangeException) { failures++; }
try { for (int i = 0; i < a.Length; i++) { i = -1; a[i] = 8; } } catch (IndexOutOfRangeException) { failures++; }
try { for (int i = 0; i < a.Length; i++) { Probe.Reset(ref i); a[i] = 8; } } catch (IndexOutOfRangeException) { failures++; }
try { for (int i = 0; i < a.Length; i--) a[i] = 3; } catch (IndexOutOfRangeException) { failures++; }
int[] other = [2,3];
try { for (int i = 0; i < other.Length; i++) { other = new int[0]; other[i] = 1; } } catch (IndexOutOfRangeException) { failures++; }
int[] victim = [1];
try { for (int i = 0; i < victim.Length; i++) { Probe.Empty(out victim); victim[i] = 0; } } catch (IndexOutOfRangeException) { failures++; }
Console.WriteLine(failures);
static class Probe {
    public static void Reset(ref int i) { i = -1; }
    public static void Empty(out int[] values) { values = new int[0]; }
}"#,
        "8\n",
    );
    assert_eq!(ir.matches("call ptr @csxx_index_data(").count(), 1);
    assert_eq!(ir.matches("icmp ult i32").count(), 6);
}

#[test]
fn snapshots_preserve_fault_order_and_pool_return_checks() {
    let ir = differential(
        r#"using System;
using System.Buffers;
int[] missing = null;
int i = 0;
int score = 0;
try { missing[i] = ++score; } catch (NullReferenceException) { score *= 10; }
try { missing[i] += ++score; } catch (NullReferenceException) { score += 2; }
try { score += missing.Length; } catch (NullReferenceException) { score += 4; }
var pool = ArrayPool<byte>.Shared;
byte[] buffer = pool.Rent(16);
try {
    for (int j = 0; j < buffer.Length; j++) {
        if (j == 1) pool.Return(buffer);
        buffer[j] = 3;
    }
} catch (ObjectDisposedException) { score += 8; }
try { buffer[i - 1] = 1; } catch (IndexOutOfRangeException) { score += 16; }
Console.WriteLine(score);
"#,
        "40\n",
    );
    assert!(ir.contains("call ptr @csxx_index_data("));
    assert!(ir.contains("icmp ult i32"));
}

#[test]
fn worker_proxies_keep_atomic_loads_and_the_backing_owner_during_collection() {
    let ir = differential(
        r#"using System;
using System.Threading.Tasks;
int[] values = [3, 5, 7];
Console.WriteLine(await Task.Run(() => Probe.Sum(values)));
Console.WriteLine(values[2]);
static class Probe {
    public static int Sum(int[] a) {
        int sum = 0;
        for (int i = 0; i < a.Length; i++) {
            string text = "0" + i;
            a[i] += int.Parse(text);
            sum += a[i];
        }
        return sum;
    }
}"#,
        "18\n9\n",
    );
    let active = ir
        .split("define internal ")
        .find(|f| f.contains("call ptr @csxx_index_data("))
        .unwrap();
    assert!(active.contains("load atomic i32"));
    assert!(active.contains("store atomic i32"));
    assert!(active.contains("call void @csxx_gc_collect("));
}

#[test]
fn stable_span_guard_uses_the_count_of_the_slice_and_preserves_its_origin() {
    let ir = differential(
        r#"using System;
int[] a = [5,6,7,8];
Span<int> target = a.AsSpan(1,2);
for (int i = 0; i < target.Length; ++i) target[i] += 3;
ReadOnlySpan<int> view = target;
int sum = 0;
for (int i = 0; i < view.Length; i++) sum += view[i];
Console.WriteLine(sum);
Console.WriteLine(a[0] + a[3]);
"#,
        "19\n13\n",
    );
    assert!(
        !ir.contains("icmp uge i32"),
        "stable slice loop should not recheck each element"
    );
}

#[test]
fn changing_the_view_or_using_different_length_keeps_the_guard() {
    let ir = differential(
        r#"using System;
byte[] a = [5,6,7,8];
Span<byte> part = a.AsSpan(1,2);
int score = 0;
try {
    for (int i = 0; i < part.Length; i++) {
        part = part.Slice(2);
        score += part[i];
    }
} catch (IndexOutOfRangeException) { score += 100; }
ReadOnlySpan<byte> small = a.AsSpan(0,1);
try {
    for (int i = 0; i < a.Length; ++i) score += small[i];
} catch (IndexOutOfRangeException) { score += 10; }
Console.WriteLine(score);
"#,
        "115\n",
    );
    assert!(ir.matches("icmp uge i32").count() >= 2);
}

#[test]
fn a_suspending_method_cannot_cache_a_raw_payload() {
    let ir = differential(
        r#"using System;
using System.Threading.Tasks;
int[] a = [1,2,3];
int sum = 0;
for (int i = 0; i < a.Length; i++) {
    await Task.Delay(1);
    sum += a[i];
}
Console.WriteLine(sum);
"#,
        "6\n",
    );
    let mut coroutines = 0;
    for f in ir
        .split("define internal ")
        .filter(|f| f.contains("presplitcoroutine"))
    {
        coroutines += 1;
        assert!(!f.contains("call ptr @csxx_index_data("));
    }
    assert_ne!(coroutines, 0);
}

#[test]
fn reentering_a_loop_refreshes_the_payload_and_dynamic_slice_origin() {
    let ir = differential(
        r#"using System;
Span<int> stack = stackalloc int[9];
stack.Fill(77);
int visits = 0;
for (int round = 0; round < 72; round++) {
    int length = (round * 5) % 8;
    int[] a = new int[length];
    Span<int> slice = stack.Slice(8 - length, length);
    for (int i = 0; i < a.Length; i++) {
        a[i] = round * 10 + i;
        if (i == 0) continue;
        if (a[i] != a[i - 1] + 1) return 2;
    }
    for (int j = 0; j < slice.Length; j++) {
        slice[j] = a[j];
        if (slice[j] != round * 10 + j) return 3;
        visits++;
    }
    for (int n = 0; n < slice.Length; n++) {
        string text = "0" + n;
        if (slice[n] != round * 10 + int.Parse(text)) return 4;
    }
}
Console.WriteLine(visits);
Console.WriteLine(stack[8]);
return 0;
"#,
        "252\n77\n",
    );
    assert!(ir.contains("call ptr @csxx_index_data("));
    assert!(ir.contains("call void @csxx_gc_collect("));
}

#[test]
fn a_struct_field_reload_or_a_pointer_or_finally_write_can_invalidate_the_guard() {
    let ir = differential(
        r#"using System;
var owner = new Owner { Items = new int[2] };
int score = 0;
try {
    for (int i = 0; i < owner.Items.Length; i++) {
        owner.Items = new int[0];
        owner.Items[i] = 4;
    }
} catch (IndexOutOfRangeException) { score++; }
int[] stable = [10, 20];
try {
    unsafe {
        for (int i = 0; i < stable.Length; i++) {
            int* pointer = &i;
            *pointer = -1;
            stable[i] = 5;
        }
    }
} catch (IndexOutOfRangeException) { score += 2; }
try {
    for (int j = 0; j < stable.Length; j++) {
        try { score += 4; } finally { j = 20; }
        stable[j] = 1;
    }
} catch (IndexOutOfRangeException) { score += 8; }
Console.WriteLine(score);
Console.WriteLine(stable[0] + stable[1]);
struct Owner { public int[] Items; }
"#,
        "15\n30\n",
    );
    // Both stores and both constant-index reads must be checked.
    assert_eq!(ir.matches("icmp ult i32").count(), 4);
}

#[test]
fn a_worker_proxy_checks_the_backing_rental_on_each_access() {
    let ir = differential(
        r#"using System;
using System.Buffers;
using System.Threading.Tasks;
byte[] bytes = ArrayPool<byte>.Shared.Rent(32);
bytes[0] = 42;
Console.WriteLine(await Task.Run(() => Probe.Read(bytes)));
static class Probe {
    public static int Read(byte[] values) {
        int total = 0;
        try {
            for (int i = 0; i < values.Length; ++i) {
                if (i == 1) ArrayPool<byte>.Shared.Return(values);
                total += values[i];
            }
        } catch (ObjectDisposedException) { return total; }
        return -1;
    }
}
"#,
        "42\n",
    );
    assert!(ir.contains("call ptr @csxx_index_data("));
    assert!(ir.contains("load atomic i8"));
}

#[test]
fn reference_arrays_use_guarded_payloads_without_proxy_checks() {
    let ir = differential(
        r#"using System;
using System.Threading.Tasks;
Item[] items = [new Item(11), new Item(31)];
string[] names = ["a", "b"];
int[] shared = [1];
Console.WriteLine(await Task.Run(() => Probe.Touch(shared)));
Console.WriteLine(Probe.Sum(items, names, 1));
Console.WriteLine(Probe.Sum(null, names, 0));
Console.WriteLine(Probe.Sum(items, names, 2));
Console.WriteLine(Probe.Sum(items, names, -1));
sealed class Item
{
    public int Value;
    public Item(int value) { Value = value; }
}
static class Probe
{
    public static int Touch(int[] data) => data[0];
    public static int Sum(Item[] items, string[] names, int index)
    {
        int total = 0;
        try
        {
            for (int i = 0; i < items.Length; i++) total += items[i].Value;
            total += names[index].Length;
            return total;
        }
        catch (NullReferenceException) { return -1; }
        catch (IndexOutOfRangeException) { return -2; }
    }
}
"#,
        "1\n43\n-1\n-2\n-2\n",
    );
    let sum = ir
        .split("define internal i32 @csxx.")
        .skip(1)
        .find(|body| body.contains("call ptr @csxx_index_data("))
        .expect("Sum should snapshot its reference arrays");
    assert_eq!(sum.matches("call ptr @csxx_index_data(").count(), 2);
    assert!(sum.contains("getelementptr ptr, ptr"));
    assert!(sum.contains("call ptr @csxx_at("));
    assert!(
        !sum.lines()
            .any(|line| line.contains("getelementptr i8, ptr") && line.ends_with(", i64 64"))
    );
}

#[test]
fn struct_arrays_and_dictionary_values_use_inline_element_offsets() {
    let ir = differential(
        r#"using System;
using System.Collections.Generic;
Pair[] pairs = [new Pair("a", 10), new Pair("b", 32)];
var map = new Dictionary<int, Pair>();
for (int i = 0; i < pairs.Length; i++) map[i] = pairs[i] with { Count = pairs[i].Count + 1 };
Console.WriteLine(Probe.Total(pairs, map));
Console.WriteLine(Probe.Total(null, map));
public readonly record struct Pair(string Label, int Count);
static class Probe
{
    public static int Total(Pair[] items, Dictionary<int, Pair> map)
    {
        int sum = 0;
        try
        {
            for (int i = 0; i < items.Length; i++)
            {
                if (map.TryGetValue(i, out var found))
                    sum += items[i].Count + found.Count + found.Label.Length;
            }
            return sum;
        }
        catch (NullReferenceException) { return -1; }
    }
}
"#,
        "88\n-1\n",
    );
    assert!(ir.contains("getelementptr %\"struct.Pair\", ptr"));
}
