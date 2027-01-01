//! Native, allocation and lifetime checks for spans of bytes.
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn csxx(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_csxx"));
    command
        .current_dir(root)
        .env_remove("CSXX_GC_PROFILE")
        .env("CSXX_GC_STATS", "0")
        .env("CSXX_GC_STRESS", "1");
    command
}

fn run(source: &str, expected: &str, release: bool) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("heap.json");
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    let result = csxx(dir.path())
        .env("CSXX_GC_PROFILE", &profile)
        .args(["run", "Program.csxx"])
        .args(release.then_some("--release"))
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
    let stats: Value = serde_json::from_slice(&fs::read(profile).unwrap()).unwrap();
    stats["totals"].clone()
}

macro_rules! shared {
    ($name:ident) => {
        #[test]
        fn $name() {
            let manifest: Value =
                serde_json::from_str(include_str!("compatibility/cases.json")).unwrap();
            let expected = manifest["match"][stringify!($name)]["stdout"]
                .as_str()
                .unwrap();
            for release in [false, true] {
                run(
                    include_str!(concat!("compatibility/match/", stringify!($name), ".csxx")),
                    expected,
                    release,
                );
            }
        }
    };
}

shared!(span_as_span);
shared!(span_writable);
shared!(span_stack);
shared!(span_bounds);
shared!(span_generic);
shared!(span_scalar);
shared!(span_order);
shared!(span_overlap);
shared!(span_prefix);
shared!(span_resolution);

#[test]
fn all_source_and_destination_ranges_match_snapshot_copy() {
    // Enumerate every start pair and length, including exact end positions.
    // A source byte's original value is its absolute index plus one.
    let source = r#"using System;
Span<byte> stack = stackalloc byte[12];
byte[] array = new byte[12];
Console.WriteLine(Ranges.Test(stack));
Console.WriteLine(Ranges.Test(array));

static class Ranges
{
    public static int Test(Span<byte> target)
    {
        int cases = 0;
        for (int n = 0; n <= target.Length; n++)
        {
            for (int from = 0; from <= target.Length - n; from++)
            {
                for (int to = 0; to <= target.Length - n; to++)
                {
                    for (int i = 0; i < target.Length; i++) target[i] = (byte)(i + 1);
                    var src = target.Slice(from, n);
                    var dst = target.Slice(to);
                    if (to < from) src.CopyTo(dst);
                    else if (!src.TryCopyTo(dst)) return -1;
                    for (int i = 0; i < target.Length; i++)
                    {
                        int original = i >= to && i < to + n ? from + (i - to) : i;
                        if (target[i] != original + 1) return -2;
                    }
                    cases++;
                }
            }
        }
        return cases;
    }
}"#;
    for release in [false, true] {
        run(source, "819\n819\n", release);
    }
}

#[test]
fn stack_sites_are_bounded_and_copy_loops_do_not_allocate() {
    let source = r#"using System;
Span<byte> left = stackalloc byte[16384];
Span<byte> right = stackalloc byte[16384];
left.Fill(7);
right.Clear();
for (int i = 0; i < ITERATIONS; i++)
{
    left.CopyTo(right);
    right.Slice(0, 128).CopyTo(right.Slice(1));
}
Console.WriteLine(right[0] + right[128] + right[16383]);"#;
    let once = source.replace("ITERATIONS", "1");
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), &once).unwrap();
    let out = csxx(dir.path())
        .args(["emit-ir", "Program.csxx"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let ir = String::from_utf8(out.stdout).unwrap();
    assert_eq!(ir.matches("alloca [16384 x i8]").count(), 2);
    assert!(ir.contains("call void @llvm.memmove."));
    let single = run(&once, "21\n", true);
    let repeated = run(&source.replace("ITERATIONS", "1024"), "21\n", true);
    for key in ["alloc_count", "allocated_bytes"] {
        assert_eq!(
            single[key].as_u64().unwrap(),
            repeated[key].as_u64().unwrap()
        );
    }
}

#[test]
fn array_owner_survives_calls_indices_and_rhs_collections() {
    let source = r#"using System;

byte[] owner = [1, 2, 3, 4];
Span<byte> inner = new Span<byte>(owner).Slice(1, 2);
owner = null;
inner[Probe.Index()] += Probe.Read();
Console.WriteLine(inner[0]);
Span<byte> result = stackalloc byte[2];
new Span<byte>(new byte[] { 42, 43 }).CopyTo(result.Slice(Probe.Index()));
Console.WriteLine(result[1]);
Probe.Destination(inner.Slice(0), Probe.Read());
Console.WriteLine(inner[1]);
var computed = Probe.Bytes().AsSpan(Probe.Index(), 2);
computed[Probe.Index()] += Probe.Read();
Console.WriteLine(computed[0]);

static class Probe
{
    public static byte[] Bytes() { return new byte[] { 8, 9 }; }
    public static int Index()
    {
        int value = 0;
        for (int i = 0; i < 16; i++)
        {
            byte[] pressure = new byte[65536];
            value += pressure[0];
        }
        return value;
    }
    public static byte Read()
    {
        return (byte)(40 + Index());
    }
    public static void Destination(Span<byte> target, byte value) { target[1] = value; }
}"#;
    for release in [false, true] {
        let stats = run(source, "42\n43\n40\n48\n", release);
        assert!(stats["collections"].as_u64().unwrap() > 1);
        assert!(stats["reclaimed_bytes"].as_u64().unwrap() >= 262144);
    }
}

#[test]
fn packet_editor_round_trip() {
    run(
        include_str!("../examples/PacketEditor/Program.csxx"),
        "Frame 43580600017F80FEFF62\nPayload 00017F80FEFF\n",
        true,
    );
}

fn invalid(source: &str, code: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    let output = csxx(dir.path())
        .env("CSXX_CLANG", "nonexistent-clang")
        .args(["check", "Program.csxx"])
        .output()
        .unwrap();
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(
        output.status.code() == Some(1)
            && message.contains(&format!("error {code}:"))
            && !message.contains("panicked"),
        "{source}\nExpected {code}, got {message}"
    );
    assert!(!dir.path().join("obj").exists());
    message
}

#[test]
fn shared_negative_diagnostics_and_origin_locations() {
    let manifest: Value = serde_json::from_str(include_str!("compatibility/cases.json")).unwrap();
    for (name, info) in manifest["reject"].as_object().unwrap() {
        if !name.starts_with("span_") {
            continue;
        }
        let source = fs::read_to_string(format!(
            "{}/tests/compatibility/reject/{name}.csxx",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let error = invalid(&source, info["csxx"].as_str().unwrap());
        if name == "span_return" || name.starts_with("span_wider_") {
            let origin = source
                .lines()
                .position(|s| s.contains("stackalloc"))
                .unwrap()
                + 1;
            let escape = source
                .lines()
                .position(|s| s.contains("return data;") || s.trim_start().starts_with("wider ="))
                .unwrap()
                + 1;
            assert!(
                error.contains(&format!("Program.csxx:{escape}:"))
                    && error.contains("origin: stackalloc at ")
                    && error.contains(&format!("Program.csxx:{origin}:"))
                    && error.contains("help:"),
                "{error}"
            );
        }
    }
}

fn reject(code: &str, cases: &[&str]) {
    for case in cases {
        invalid(
            &format!(
                "using System;\nusing System.Threading.Tasks;\nusing System.Collections.Generic;\nusing System.Runtime.InteropServices;\n{case}\n"
            ),
            code,
        );
    }
}

#[test]
fn stack_limits_and_repeated_allocations_are_checked_before_lowering() {
    reject(
        "CSXX2029",
        &[
            "Span<byte> s = stackalloc byte[16385];",
            "Span<byte> s = stackalloc byte[int.MaxValue];",
            "Span<byte> s = stackalloc byte[unchecked((int)uint.MaxValue)];",
            "int n = 8; Span<byte> s = stackalloc byte[n];",
            "Span<byte> s = stackalloc byte[4294967296];",
            "Span<byte> s = stackalloc int[2];",
            "Span<byte> s = stackalloc string[1];",
            "Span<byte> s = stackalloc byte[] { 1, 2 };",
            "Span<byte> s = stackalloc[] { 1, 2 };",
            "var s = stackalloc byte[1];",
            "Span<byte> s = default; s = stackalloc byte[4];",
            "for (int i=0; i<1; i++) { Span<byte> s = stackalloc byte[4]; }",
            "while (true) { Span<byte> s = stackalloc byte[4]; break; }",
            "do { Span<byte> s = stackalloc byte[4]; } while (false);",
            "byte[] a = [1]; foreach (byte b in a) { Span<byte> s = stackalloc byte[1]; }",
            "Span<byte> a = stackalloc byte[16384]; Span<byte> b = stackalloc byte[16384]; Span<byte> c = stackalloc byte[0];",
            "Span<byte> a = stackalloc byte[16383]; Span<byte> b = stackalloc byte[16383]; Span<byte> c = stackalloc byte[1];",
            "Span<byte> x = stackalloc byte[1]; struct Span<T> { public int Count; }",
        ],
    );
    let sites = (0..65)
        .map(|i| format!("Span<byte> s{i} = stackalloc byte[0];\n"))
        .collect::<String>();
    reject("CSXX2029", &[&sites]);
    reject(
        "CSXX2009",
        &["Span<byte> s = stackalloc byte[int.MaxValue + 1];"],
    );
}

#[test]
fn as_span_requires_system_and_a_scalar_array() {
    for source in [
        "byte[] x = [1]; x.AsSpan().Clear();",
        "byte[] x = [1]; System.Span<byte> y = x.AsSpan();",
        "System.Span<byte> y = (new byte[1]).AsSpan();",
        "System.Span<byte> y = B.Get().AsSpan(); static class B { public static byte[] Get() => new byte[1]; }",
    ] {
        let error = invalid(source, "CSXX2028");
        assert!(error.contains("import System"), "{error}");
    }
    reject("CSXX2028", &["byte[] x = [1]; x.AsSpan(0, 1, 0);"]);
    reject("CSXX2003", &["byte[] x = [1]; x.AsSpan(1L);"]);
    reject("CSXX2028", &["string[] x = [\"one\"]; x.AsSpan();"]);
}

#[test]
fn as_span_imports_stay_in_the_declaring_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk" />"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        "using System; byte[] data = [7]; Console.WriteLine(Reader.Read(data));",
    )
    .unwrap();
    let reader =
        "static class Reader { public static byte Read(byte[] data) => data.AsSpan(0)[0]; }";
    let path = root.join("Reader.csxx");
    let check = || csxx(root).args(["check", "."]).output().unwrap();
    fs::write(&path, reader).unwrap();
    let out = check();
    let error = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1), "{error}");
    assert!(
        error.contains("Reader.csxx:1:") && error.contains("CSXX2028"),
        "{error}"
    );
    fs::write(path, format!("using System;\n{reader}")).unwrap();
    let out = check();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn aliases_cannot_bypass_readonly_or_escape_checks() {
    reject(
        "CSXX2028",
        &[
            "var bad = Factory.Make(); static class Factory { public static Span<byte> Make() { Span<byte> tmp = stackalloc byte[8]; return tmp; } }",
            "Span<byte> x = stackalloc byte[1]; var alias = x.Slice(0); Func<int> fn = () => alias.Length;",
            "Span<byte> x = stackalloc byte[1]; var copy = (ReadOnlySpan<byte>)x; var t = Task.Run(() => copy[0]);",
            "Span<byte> x = stackalloc byte[1]; ReadOnlySpan<byte> empty = default; var choice = x.Length > 0 ? x : empty; Func<int> f = () => choice[0];",
            "Span<byte> x = stackalloc byte[1]; var a = new[] { x };",
            "var box = new List<Span<byte>>();",
            "Span<byte> x = stackalloc byte[1]; var a = Echo.Id(x.Slice(0)); static class Echo { public static T Id<T>(T data) => data; }",
            "Span<byte> x = stackalloc byte[1]; Echo.Out(out x[0]); static class Echo { public static void Out(out byte value) { value=9; } }",
            "Span<byte> x = stackalloc byte[1]; Echo.Arg(ref x); static class Echo { public static void Arg<T>(ref T value) {} }",
            "var t = Task.Run(() => { Span<byte> x = stackalloc byte[8]; return x.Length; });",
            "static class Use { public static void Read(Span<byte> view) { Span<byte> x = stackalloc byte[1]; view = x; } }",
            "class Bad { public Span<byte> Buffer { get; set; } }",
            "struct Bad { public Span<byte> Buffer; }",
            "Span<byte> x = stackalloc byte[1]; long ptr = x.Data;",
            "Span<byte> x = stackalloc byte[1]; x.Owner = null;",
            "var x = new Span<byte> { Count = 99 };",
            "Span<byte> x = stackalloc byte[1]; ReadOnlySpan<byte> r = x; var y = true ? x : r; y.Clear();",
            "ReadOnlySpan<byte> x = stackalloc byte[1]; x.Slice(0).Fill(3);",
        ],
    );
    reject(
        "CSXX2003",
        &[
            "ReadOnlySpan<byte> x = stackalloc byte[1]; var y = (Span<byte>)x;",
            "ReadOnlySpan<byte> x = stackalloc byte[1]; var y = new Span<byte>(x);",
            "Span<byte> x = stackalloc byte[1]; ReadOnlySpan<byte> r = x; x.CopyTo(r);",
            "Span<byte> x = stackalloc byte[1]; ReadOnlySpan<byte> r = x; r.TryCopyTo(r);",
        ],
    );
    reject(
        "CSXX1002",
        &[
            "static class Bad { [DllImport(\"__Internal\")] public static extern void Store(Span<byte> value); }",
            "Span<byte> x = stackalloc byte[1]; long raw = (long)x;",
        ],
    );
    reject(
        "CSXX2015",
        &["Span<byte> x = stackalloc byte[1]; unsafe { byte *p = &x[0]; }"],
    );
    reject(
        "CSXX2008",
        &[
            "Span<byte> x = stackalloc byte[1]; Pick.Go(x, x); static class Pick { public static void Go(Span<byte> a, ReadOnlySpan<byte> b) {} public static void Go(ReadOnlySpan<byte> a, Span<byte> b) {} }",
        ],
    );
}

#[test]
fn synchronous_prefix_keeps_ordinary_results_and_no_stack_views_in_the_coroutine() {
    let source = r#"using System;
using System.Threading.Tasks;
int count = 1;
byte[] owner = [4, 5, 6];
string label = "before";
{
    Span<byte> work = stackalloc byte[3];
    owner.AsSpan().CopyTo(work);
    owner = null;
    for (int i = 0; i < work.Length; ++i) count += work[i];
    Check.Retain(ref count, out owner, out label);
    work.CopyTo(owner);
}
await Task.Delay(2);
Console.WriteLine($"{label} {count} {owner[1]}");
try { await Check.Fail(); }
catch (IndexOutOfRangeException) { Console.WriteLine("caught"); }

static class Check {
    public static void Retain(ref int n, out byte[] bytes, out string text) {
        bytes = new byte[3];
        n++;
        text = "after " + n;
        for (int j = 0; j < 80; j++) {
            byte[] pressure = new byte[100];
        }
    }
    public static async Task Fail() {
        Span<byte> scratch = stackalloc byte[1];
        scratch[1] = 255;
        await Task.Delay(2);
    }
}"#;
    for release in [false, true] {
        run(source, "after 17 17 5\ncaught\n", release);
    }
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    let output = csxx(dir.path())
        .args(["emit-ir", "Program.csxx"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let ir = String::from_utf8(output.stdout).unwrap();
    let functions = ir
        .split("define internal ")
        .skip(1)
        .map(|f| f.split("\n}").next().unwrap())
        .collect::<Vec<_>>();
    assert!(functions.iter().any(|f| f.contains("presplitcoroutine")));
    for f in functions.iter().filter(|f| f.contains("presplitcoroutine")) {
        assert!(!f.contains("%csxx.span") && !f.contains("%stack."), "{f}");
    }
    assert_eq!(
        functions
            .iter()
            .filter(|f| f.contains("noinline") && f.contains("%stack."))
            .count(),
        2
    );
}

#[test]
fn suspension_rejects_pointers_early_exits_and_views_in_the_same_statement() {
    reject(
        "CSXX2028",
        &[
            "int i = 2; unsafe { *(&i) = 9; } Span<byte> bytes = stackalloc byte[16]; bytes.Fill(5); i += bytes[0]; await Task.Delay(1); Console.WriteLine(i);",
            "if (args.Length != 0) return; Span<byte> x = stackalloc byte[4]; x.Clear(); await Task.Delay(1);",
            "try { Span<byte> x = stackalloc byte[4]; x.Clear(); } finally {} await Task.Delay(1);",
            "Span<byte> x = stackalloc byte[4]; var alias = x.Slice(1); await Task.Delay(1); alias[0] = 1;",
            "Span<byte> x = stackalloc byte[4]; await Task.Delay(x.Length);",
            "await Task.Delay(1); Span<byte> x = stackalloc byte[4]; x.Clear();",
        ],
    );
}

#[test]
fn pointer_stackalloc_shares_span_budget_and_cannot_escape() {
    reject(
        "CSXX2029",
        &[
            "unsafe { float* p = stackalloc int[3]; }",
            "unsafe { int* p = stackalloc int[-1]; }",
            "unsafe { int n = 2; int* p = stackalloc int[n]; }",
            "unsafe { for (int i = 0; i < 2; i++) { long* p = stackalloc long[1]; } }",
            "unsafe { long* p = stackalloc long[2049]; }",
            "unsafe { P* p = stackalloc P[1025]; } struct P { public byte tag; public long value; }",
            "unsafe { Span<P> p = stackalloc P[1025]; } struct P { public byte tag; public long value; }",
            "unsafe { int* a = stackalloc int[4096]; Span<int> b = stackalloc int[4096]; byte* c = stackalloc byte[1]; }",
        ],
    );
    reject("CSXX1003", &["int* p = stackalloc int[2];"]);
    reject(
        "CSXX1002",
        &["unsafe { string* p = stackalloc string[2]; }"],
    );
    reject(
        "CSXX2029",
        &["unsafe { P* p = stackalloc P[1]; } struct P { public string data; }"],
    );
    reject(
        "CSXX2015",
        &[
            "static unsafe class P { public static int* Bad() { int* p = stackalloc int[2]; return p; } }",
            "static unsafe class P { public static int* Bad() { int* p = stackalloc int[2]; int* q = p + 1; return q; } }",
            "static unsafe class P { public static int* Bad() { int* p = stackalloc int[2]; return &p[1]; } }",
            "static unsafe class P { static int* Next(int* p) => p + 1; public static int* Bad() { int* p = stackalloc int[2]; return Next(p); } }",
        ],
    );
    reject(
        "CSXX2028",
        &["unsafe { int* p = stackalloc int[1]; p[0] = 3; } await Task.Delay(1);"],
    );
}
