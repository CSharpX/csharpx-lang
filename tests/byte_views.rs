//! Exercise the native inline layout and its GC roots under real collections.
use serde_json::Value;
use std::{fs, process::Command};

fn run(source: &str, expected: &str, release: bool, stress: bool) -> Value {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let profile = root.join("profile.json");
    fs::write(root.join("Program.csxx"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["run", "Program.csxx"])
        .args(release.then_some("--release"))
        .env("CSXX_GC_STRESS", if stress { "1" } else { "0" })
        .env("CSXX_GC_PROFILE", &profile)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        expected
    );
    let data: Value = serde_json::from_slice(&fs::read(profile).unwrap()).unwrap();
    data["totals"].clone()
}

#[test]
fn nested_views_retain_only_their_array_and_see_mutations() {
    let source = r#"using System;
byte[] bytes = [0, 1, 2, 3, 4];
ReadOnlySpan<byte> all = bytes;
var inner = all.Slice(1, 4).Slice(1, 2);
bytes[2] = 42;
bytes = null;
all = default;
int position = Probe.Pressure();
Console.WriteLine(inner[position]);
Console.WriteLine(Probe.Sum(inner, Probe.Pressure()));
Console.WriteLine(Probe.Sum(new ReadOnlySpan<byte>(new byte[] { 8, 9 }), Probe.Pressure()));
Console.WriteLine(new ReadOnlySpan<byte>(new byte[] { 4, 5 }, Probe.Pressure(), 1)[0]);
static class Probe {
    public static int Pressure() {
        int result = 0;
        for (int i = 0; i < 32; i++) {
            byte[] trash = new byte[65536];
            result += trash[0];
        }
        return result;
    }
    public static int Sum(ReadOnlySpan<byte> bytes, int initial) {
        foreach (var b in bytes) initial += b;
        return initial;
    }
}"#;
    for release in [false, true] {
        for stress in [false, true] {
            let stats = run(source, "42\n45\n17\n4\n", release, stress);
            assert!(stats["collections"].as_u64().unwrap() > 1, "{stats}");
            assert!(stats["reclaimed_bytes"].as_u64().unwrap() >= 65536);
        }
    }
}

#[test]
fn slicing_does_not_allocate_or_copy_the_payload() {
    let source = r#"using System;
byte[] data = [255, 32];
ReadOnlySpan<byte> view = data;
for (int i = 0; i < ITERATIONS; i++) view = view.Slice(0, view.Length);
data[1] = 42;
Console.WriteLine(view[1]);
"#;
    let once = run(&source.replace("ITERATIONS", "1"), "42\n", true, true);
    let many = run(&source.replace("ITERATIONS", "4096"), "42\n", true, true);
    for name in ["alloc_count", "allocated_bytes"] {
        assert_eq!(once[name].as_u64().unwrap(), many[name].as_u64().unwrap());
    }
}

#[test]
fn constructor_ranges_indices_and_evaluation_order() {
    let source = r#"using System;
byte[] data = [1, 2, 3, 4];
var view = new ReadOnlySpan<byte>(data, 1, 2);
int n = 0;
Console.WriteLine(view.Slice(n++, ++n)[1]);
Console.WriteLine(n);
Console.WriteLine(view.Slice(2, 0).IsEmpty);
Console.WriteLine(view.Slice(2).IsEmpty);
Console.WriteLine(new ReadOnlySpan<byte>().IsEmpty);
Console.WriteLine(System.ReadOnlySpan<System.Byte>.Empty.Length);
byte[] missing = null;
ReadOnlySpan<byte> empty = missing;
Console.WriteLine(empty.IsEmpty);
Console.WriteLine(new ReadOnlySpan<byte>(null, 0, 0).Length);
int errors = 0;
try { Console.WriteLine(view[-1]); } catch (IndexOutOfRangeException) { errors++; }
try { Console.WriteLine(view[2]); } catch (IndexOutOfRangeException) { errors++; }
try { Console.WriteLine(empty[0]); } catch (IndexOutOfRangeException) { errors++; }
try { Console.WriteLine(view.Slice(2, 0)[0]); } catch (IndexOutOfRangeException) { errors++; }
try { Console.WriteLine(view.Slice(-1).Length); } catch (ArgumentOutOfRangeException) { errors++; }
try { Console.WriteLine(view.Slice(3).Length); } catch (ArgumentOutOfRangeException) { errors++; }
try { Console.WriteLine(view.Slice(0, -1).Length); } catch (ArgumentOutOfRangeException) { errors++; }
try { Console.WriteLine(view.Slice(1, 2147483647).Length); } catch (ArgumentOutOfRangeException) { errors++; }
try { Console.WriteLine(view.Slice(2147483647, 1).Length); } catch (ArgumentOutOfRangeException) { errors++; }
try { Console.WriteLine(new ReadOnlySpan<byte>(null, 1, 0).Length); } catch (ArgumentOutOfRangeException) { errors++; }
try { Console.WriteLine(new ReadOnlySpan<byte>(data, 2, 2147483647).Length); } catch (ArgumentOutOfRangeException) { errors++; }
Console.WriteLine(errors);
"#;
    for release in [false, true] {
        run(
            source,
            "3\n2\nTrue\nTrue\nTrue\n0\nTrue\n0\n11\n",
            release,
            true,
        );
    }
}

#[test]
fn array_view_overloads_and_example() {
    run(
        include_str!("compatibility/match/readonly_bytes.csxx"),
        "4 2 88\n155\n42\n364\narray\nview\n0\nTrue\nTrue\nindex\nrange\n",
        true,
        true,
    );
    run(
        include_str!("../examples/ByteViews/Program.csxx"),
        "63\n65\nTrue\n",
        true,
        true,
    );
}

#[test]
fn conversions_casts_and_conditional_views() {
    run(
        r#"using System;
byte[] source = [1, 2, 3, 4];
ReadOnlySpan<byte> all = source;
var first = all.Slice(0, 1);
var chosen = source.Length > 0 ? source : first;
Console.WriteLine(chosen.Length);
var selected = source.Length > 0 ? first : source;
Console.WriteLine(selected.Length);
var cast = (ReadOnlySpan<byte>)source;
source[1] = 42;
Console.WriteLine(cast[1]);
cast = null;
Console.WriteLine(cast.IsEmpty);
Console.WriteLine(((ReadOnlySpan<byte>)null).IsEmpty);
var alias = new System.ReadOnlySpan<System.Byte>(source, 1, 2);
Console.WriteLine(alias[0]);
foreach (var b in alias) {
    Func<byte> item = () => b;
    Console.WriteLine(item());
}
Console.WriteLine(Probe.Read(source));
Console.WriteLine(Probe.Read(null));
Console.WriteLine(Probe.Read(default));
static class Probe {
    public static int Read(ReadOnlySpan<byte> data) => data.Length;
}"#,
        "4\n1\n42\nTrue\nTrue\n42\n42\n3\n4\n0\n0\n",
        true,
        true,
    );
}

#[test]
fn only_the_reserved_system_type_binds_to_the_private_layout() {
    run(
        r#"using System;
var app = new ReadOnlySpan<byte> { Count = 9 };
byte[] backing = [42];
System.ReadOnlySpan<byte> view = backing;
Console.WriteLine(app.Count + view[0]);
struct ReadOnlySpan<T> { public int Count; }
static class ByteViewOps {
    public static byte Read(System.ReadOnlySpan<byte> bytes, int index) => 0;
}"#,
        "51\n",
        true,
        true,
    );
}

#[test]
fn synchronous_helpers_can_create_views_for_workers() {
    run(
        r#"using System;
using System.Threading.Tasks;
byte[] data = [1, 42, 3];
var reader = new Reader();
Console.WriteLine(reader.Read(data));
Func<byte> local = () => new ReadOnlySpan<byte>(data)[1];
Console.WriteLine(local());
Console.WriteLine(await Task.Run(() => Reader.Parse(data)));

class Reader {
    public byte Read(byte[] bytes) => ReadView(bytes);
    public byte ReadView(ReadOnlySpan<byte> view) => view[1];
    public static int Parse(byte[] bytes) {
        ReadOnlySpan<byte> view = bytes;
        return view.Slice(1)[0];
    }
}"#,
        "42\n42\n42\n",
        true,
        true,
    );
}

fn reject(code: &str, message: &str, cases: &[&str]) {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("Program.csxx");
    let prefix = r#"using System;
using System.Threading.Tasks;
using System.Runtime.InteropServices;
using System.Collections.Generic;
byte[] backing = [42];
ReadOnlySpan<byte> bytes = backing;
"#;
    for &source in cases {
        fs::write(&file, format!("{prefix}{source}\n")).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("check")
            .arg(&file)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && error.contains(code) && error.contains(message),
            "{source}\nExpected {code} containing {message:?}\nGot {output:?}",
        );
    }
}

#[test]
fn views_cannot_escape_into_storage_or_lambdas() {
    reject(
        "CSXX2028",
        "arrays cannot contain",
        &[
            "var a = new ReadOnlySpan<byte>[1];",
            "var a = new[] { bytes };",
        ],
    );
    reject(
        "CSXX2028",
        "arrays, tasks or indirect",
        &[
            "var a = new ReadOnlySpan<byte>[1, 1];",
            "Task<ReadOnlySpan<byte>> leak = default;",
        ],
    );
    reject(
        "CSXX2028",
        "field cannot",
        &[
            "class Holder { public ReadOnlySpan<byte> View; }",
            "struct Holder { public ReadOnlySpan<byte> View; }",
            "class Box<T> { public ReadOnlySpan<byte> View; }",
            "class Holder { public ReadOnlySpan<byte> View { get; set; } }",
        ],
    );
    reject(
        "CSXX2028",
        "returning",
        &[
            "static class Leaks { public static ReadOnlySpan<byte> Read() { ReadOnlySpan<byte> b = stackalloc byte[4]; return b; } }",
            "interface Leaks { ReadOnlySpan<byte> Read(); }",
            "class Holder { public ReadOnlySpan<byte> Read(scoped ReadOnlySpan<byte> data) => data; }",
        ],
    );
    reject(
        "CSXX2028",
        "generic type argument",
        &[
            "var box = new List<ReadOnlySpan<byte>>();",
            "var same = Pass.Echo(bytes); static class Pass { public static T Echo<T>(T value) => value; }",
            "Action<ReadOnlySpan<byte>> a = data => Console.WriteLine(data[0]); a(bytes);",
        ],
    );
    reject(
        "CSXX2028",
        "cannot capture",
        &[
            "Func<byte> capture = () => bytes[0];",
            "var x = bytes; Func<byte> read = () => x[0];",
            "var x = true ? bytes : backing; Func<byte> read = () => x[0];",
            "var x = (ReadOnlySpan<byte>) backing; Func<byte> read = () => x[0];",
            "var x = bytes.Slice(0); Func<byte> read = () => x[0];",
            "var task = Task.Run(() => bytes.Length);",
            "class Holder { public void Save(ReadOnlySpan<byte> data) { Func<byte> fn = () => data[0]; } }",
            "class Holder { public void Save(ReadOnlySpan<byte> data) { var fn = Task.Run(() => data[0]); } }",
            "ReadOnlySpan<byte> uninit; uninit = bytes; Func<byte> save = () => uninit[0];",
            "class Holder { public Holder(ReadOnlySpan<byte> view) { Func<byte> copy = () => view[0]; } }",
            "static class Leak { public static void Go(ReadOnlySpan<byte> view) { var t = Task.Run(() => { ReadOnlySpan<byte> copy = view; return copy.Length; }); } }",
            "ReadOnlySpan<byte> uninit; uninit = bytes; var t = Task.Run(() => uninit[0]);",
        ],
    );
    reject(
        "CSXX2028",
        "cannot be made nullable",
        &["ReadOnlySpan<byte>? missing = default;"],
    );
}

#[test]
fn views_cannot_be_borrowed_or_passed_to_native_code() {
    reject(
        "CSXX2028",
        "only synchronous",
        &[
            "static class Leaks { public static void Use(ref ReadOnlySpan<byte> data) {} }",
            "static class Leaks { public static void Use(out ReadOnlySpan<byte> data) { data = default; } }",
            "var holder = new Holder(); holder.Modify(ref bytes); class Holder { public void Modify(ref ReadOnlySpan<byte> value) {value = default;} }",
        ],
    );
    reject(
        "CSXX2028",
        "without ref or out",
        &[
            "Probe.Use(ref bytes); static class Probe { public static void Use<T>(ref T arg) {} }",
            "Probe.Use(out bytes); static class Probe { public static void Use<T>(out T arg) { arg = default; } }",
        ],
    );
    reject(
        "CSXX2028",
        "read-only",
        &[
            "Holder.Modify(ref bytes[0]); static class Holder { public static void Modify(ref byte value) { value = 0; } }",
            "Holder.Modify(out bytes[0]); static class Holder { public static void Modify(out byte value) { value = 0; } }",
            "Holder.Modify(ref bytes.Length); static class Holder { public static void Modify(ref int value) { value = 0; } }",
        ],
    );
    reject(
        "CSXX1002",
        "extern methods require",
        &[
            "static class Leaks { [DllImport(\"__Internal\")] public static extern void Use(ReadOnlySpan<byte> data); }",
        ],
    );
    reject(
        "CSXX2015",
        "mutable unmanaged local",
        &["unsafe { var pointer = &bytes; }"],
    );
}

#[test]
fn views_cannot_cross_suspension() {
    reject(
        "CSXX2028",
        "suspension",
        &[
            "await Task.Delay(1); Console.WriteLine(bytes[0]);",
            "static class Later { public static async Task<int> Read() { var v = new ReadOnlySpan<byte>(new byte[1]); await Task.Delay(1); return v[0]; } }",
            "static class Later { public static async Task<int> Offset() { await Task.Delay(1); return 0; } public static async Task<int> Read() { return new ReadOnlySpan<byte>(new byte[1])[await Offset()]; } }",
            "static class Reads { public static byte First(ReadOnlySpan<byte> data) => data[0]; public static async Task<int> Read() { await Task.Delay(1); return First(new byte[1]); } }",
            "var t = Task.Run(() => { var copy = new ReadOnlySpan<byte>(new byte[1]); return copy[0]; });",
            "var t = Task.Run(async () => { var copy = new ReadOnlySpan<byte>(new byte[1]); await Task.Delay(1); return copy[0]; });",
        ],
    );
    reject(
        "CSXX2028",
        "synchronous",
        &[
            "static class Later { public static async Task<int> Read(ReadOnlySpan<byte> b) { await Task.Delay(1); return b[0]; } }",
        ],
    );
    reject(
        "CSXX2028",
        "returning",
        &[
            "var t = Task.Run(() => new ReadOnlySpan<byte>(new byte[1]));",
            "var t = Task.Run(() => { ReadOnlySpan<byte> local = new byte[1]; return local; });",
            "static class Later { public static async Task<ReadOnlySpan<byte>> Read() { await Task.Delay(1); return default; } }",
            "var t = Task.Run(async () => { await Task.Delay(1); return new ReadOnlySpan<byte>(new byte[1]); });",
        ],
    );
}

#[test]
fn readonly_properties_indices_and_layout_are_protected() {
    reject(
        "CSXX2028",
        "read-only",
        &[
            "bytes.Length = 2;",
            "bytes[0] = 99;",
            "bytes[0]++;",
            "var x = bytes.Slice(0); x[0] += 1;",
        ],
    );
    reject(
        "CSXX2010",
        "expression cannot be assigned",
        &["bytes.IsEmpty = true;"],
    );
    reject(
        "CSXX2028",
        "no accessible member",
        &[
            "int x = bytes.Owner.Length;",
            "int x = bytes.Start;",
            "int x = bytes.Count;",
            "bytes.Owner[0] = 4;",
            "var x = bytes.Slice(0); x.Owner = backing;",
        ],
    );
    reject(
        "CSXX2028",
        "no writable fields",
        &[
            "var copy = new ReadOnlySpan<byte> { Count = 999 };",
            "var x = new ReadOnlySpan<byte>(backing, 0, 1) { Start = 2 };",
        ],
    );
}

#[test]
fn only_supported_byte_array_operations_bind() {
    reject(
        "CSXX2028",
        "unsupported span element",
        &["ReadOnlySpan<string> x = default;"],
    );
    reject(
        "CSXX2028",
        "expected ReadOnlySpan<byte>",
        &[
            "var x = bytes.Slice(0,1,2);",
            "var x = new ReadOnlySpan<byte>(backing,1);",
        ],
    );
    reject(
        "CSXX2003",
        "cannot convert",
        &[
            "var x = new ReadOnlySpan<byte>(bytes);",
            "var x = new ReadOnlySpan<byte>(new int[1]);",
            "ReadOnlySpan<byte> x = new int[1];",
            "byte[] copy = bytes;",
            "var x = bytes.Slice(1L);",
        ],
    );
}
