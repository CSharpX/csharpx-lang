//! Execute the unoptimized control and the optimized code on the same source.
//! Rebuilding in place also verifies that the two switch values invalidate IR.
use std::{fs, path::Path, process::Command};

fn run(folder: &Path, bounds: bool, inline: bool, expected: &str) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(folder)
        .args(["run", "Test.csxx", "--release"])
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_WORKERS", "2")
        .env("CSXX_ARRAY_BOUNDS", if bounds { "1" } else { "0" })
        .env("CSXX_INLINE", if inline { "1" } else { "0" })
        .env_remove("CSXX_GC_PROFILE")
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
    fs::read_to_string(folder.join("obj/Release/Test.ll")).unwrap()
}

fn differential(code: &str, expected: &str) -> String {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("Test.csxx"), code).unwrap();
    let control = run(folder.path(), false, false, expected);
    assert!(!control.contains("call i32 @csxx_private_equal("));
    assert!(!control.contains("alwaysinline"));
    run(folder.path(), true, true, expected)
}

#[test]
fn descending_and_inclusive_guard_cover_empty_and_sliced_inputs() {
    let ir = differential(
        r#"using System;
int[] a = [1,2,3,4];
Console.WriteLine(Sums.Test(a));
Console.WriteLine(Sums.Test(new int[0]));
static class Sums {
    public static int Test(int[] a) {
        int sum = 0;
        for (int i = a.Length - 1; i >= 0; --i) sum = sum * 10 + a[i];
        ReadOnlySpan<int> part = a;
        if (a.Length > 0) return sum + Sub(part.Slice(1));
        return sum + Sub(part);
    }
    public static int Sub(ReadOnlySpan<int> part) {
        int sum = 0;
        checked {
            for (int j = 0; j <= part.Length - 1; j = j + 1) sum += part[j];
            for (int k = part.Length - 1; k >= 0; k--) sum += part[k];
        }
        return sum;
    }
}"#,
        "4339\n0\n",
    );
    assert!(!ir.contains("icmp ult i32"));
    // Only the inline Slice helper checks a range, neither loop indexes a
    // different span or performs a second per-element check.
    assert!(!ir.contains("span index out of bounds"));
    assert!(ir.contains("alwaysinline"));
}

#[test]
fn mismatched_or_mutated_guards_still_check_before_reading() {
    let ir = differential(
        r#"using System;
int[] a = [1,2,3];
int failures = 0;
try {for (int i = a.Length; i >= 0; --i) failures += a[i];} catch (IndexOutOfRangeException) { failures++; }
try {for (int i = a.Length - 1; i >= 0; i--) { i++; failures += a[i]; }} catch (IndexOutOfRangeException) { failures++; }
try {for (int i = 0; i <= a.Length - 1; i -= 1) failures += a[i];} catch (IndexOutOfRangeException) { failures++; }
try {for (int i = a.Length - 1; i >= -1; --i) failures += a[i];} catch (IndexOutOfRangeException) { failures++; }
Console.WriteLine(failures);"#,
        "11\n",
    );
    assert_eq!(ir.matches("icmp ult i32").count(), 4);
}

#[test]
fn private_byte_comparisons_skip_only_fully_matched_in_range_prefixes() {
    let ir = differential(
        r#"using System;
using System.Buffers;
byte[] x = [44,1,2,3,255];
byte[] y = [1,2,3,255];
Console.WriteLine(Probe.Compare(x,1,y,0,4,0));
Console.WriteLine(Probe.Compare(x,0,y,0,5,0));
x[3] = 4;
Console.WriteLine(Probe.Compare(x,1,y,0,4,0));
Console.WriteLine(Probe.Compare(x,1,y,0,4,3));
Console.WriteLine(Probe.Compare(null,1,y,0,0,0));
try { Probe.Compare(null,0,y,0,1,0); } catch(NullReferenceException) {Console.WriteLine("null");}
try { Probe.Compare(x,-1,y,0,1,0); } catch(IndexOutOfRangeException) {Console.WriteLine("negative");}
try { Probe.Compare(x,1,y,int.MaxValue,1,0); } catch(IndexOutOfRangeException) {Console.WriteLine("past");}
var pool=ArrayPool<byte>.Shared;
byte[] rented=pool.Rent(8);
pool.Return(rented);
try { Probe.Compare(rented,0,y,0,1,0); } catch(ObjectDisposedException) {Console.WriteLine("returned");}
static class Probe {
    public static int Compare(byte[] a, int start, byte[] b, int offset, int count, int from) {
        int i = from;
        while (i < count && a[start + i] == b[i + offset]) { i++; }
        return i;
    }
}"#,
        "4\n0\n2\n4\n0\nnull\nnegative\npast\nreturned\n",
    );
    assert_eq!(ir.matches("call i32 @csxx_private_equal(").count(), 1);
    assert!(ir.contains("bytes.scalar"));
    assert!(ir.contains("call ptr @csxx_index_data("));
}

#[test]
fn worker_aliases_and_coroutines_use_local_headers_and_current_tls() {
    let ir = differential(
        r#"using System;
using System.Threading.Tasks;
int[] data = [11,12,13];
byte[] a = [5,6,7];
byte[] b = [5,6,8];
var pending=Task.Run(() => Reader.Check(data,a,b));
Console.WriteLine(await pending);
Console.WriteLine(data[0]);
Console.WriteLine(await Task.Run(() => Reader.Check(data,a,a)));
static class Reader {
    public static int Check(int[] data,byte[] a,byte[] b) {
        var box=new Holder(data);
        box.Data[0]++;
        int i=0;
        int count=a.Length;
        while (i < count && a[i] == b[i]) i++;
        return i + box.Data[0];
    }
}
sealed class Holder {
    public int[] Data;
    public Holder(int[] data){Data=data;}
}"#,
        "14\n12\n16\n",
    );
    assert!(!ir.contains("call ptr @csxx_pending_slot("));
    assert!(!ir.contains("call ptr @csxx_due_slot("));
    assert!(ir.contains("call i32 @csxx_private_equal("));
    assert!(ir.contains("load atomic i32"));
    assert!(ir.contains("store atomic i32"));
}

#[test]
fn inlining_preserves_dictionary_mutation_and_exception_order() {
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("Test.csxx"), r#"using System;
using System.Collections.Generic;
var map = new Dictionary<int,int>();
for (int i = 0; i < 32; i++) map.Add(i*512, i);
map.Remove(512);
map.Add(512, 42);
Console.WriteLine(map.TryGetValue(512, out int value));
Console.WriteLine(value);
map.Clear();
Console.WriteLine(map.TryGetValue(512, out value));
Console.WriteLine(value);
var holder = new Sample();
holder.Data[0] = holder.Swap();
Console.WriteLine(holder.Data[0]);
try { holder.Data[4] = holder.Change(); } catch(IndexOutOfRangeException) { Console.WriteLine(holder.Data[0]); }
sealed class Sample {
    public int[] Data;
    public Sample() { Data = new int[1]; }
    public int Swap() { Data=new int[] {7}; return 9; }
    public int Change() { Data[0]++; return 17; }
}
"#).unwrap();
    let expected = "True\n42\nFalse\n0\n7\n8\n";
    let before = run(folder.path(), true, false, expected);
    let after = run(folder.path(), true, true, expected);
    assert!(!before.contains("alwaysinline"));
    assert!(after.contains("alwaysinline"));
    assert!(after.contains("call ptr @csxx_due_slot("));
    assert!(after.contains("call ptr @csxx_pending_slot("));
}
