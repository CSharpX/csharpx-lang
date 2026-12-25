//! Additional native, GC and rejection tests for scalar span specializations.
use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

fn compiler(dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
    cmd.current_dir(dir)
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_WORKERS", "2")
        .env_remove("CSXX_GC_PROFILE");
    cmd
}

fn run(source: &str, expected: &str) {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    for release in [false, true] {
        let result = compiler(dir.path())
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
    }
}

#[test]
fn wide_copies_match_a_snapshot_at_every_offset() {
    // The value patterns change every byte of each word. A move using an
    // element count as a byte count cannot pass, even for adjacent slots.
    let template = r#"
static class CLASS {
    public static int Check(Span<TYPE> target) {
        int cases = 0;
        for (int n = 0; n <= target.Length; n++) {
            for (int from = 0; from <= target.Length - n; from++) {
                for (int to = 0; to <= target.Length - n; to++) {
                    for (int i = 0; i < target.Length; i++) target[i] = (i + 1) * PATTERN;
                    ReadOnlySpan<TYPE> source = target.Slice(from, n);
                    var dest = target.Slice(to);
                    if (to < from) source.CopyTo(dest);
                    else if (!source.TryCopyTo(dest)) return -1;
                    for (int i = 0; i < target.Length; i++) {
                        int old = i >= to && i < to + n ? from + (i - to) : i;
                        if (target[i] != (old + 1) * PATTERN) return -2;
                    }
                    cases++;
                }
            }
        }
        return cases;
    }
}
"#;
    let mut src = String::from(
        r#"using System;
Span<int> ints = stackalloc int[12];
Span<long> longs = stackalloc long[12];
Console.WriteLine(Words.Check(ints));
Console.WriteLine(Words.Check(new int[12]));
Console.WriteLine(Wide.Check(longs));
Console.WriteLine(Wide.Check(new long[12]));
"#,
    );
    for (name, ty, pattern) in [
        ("Words", "int", "16843009"),
        ("Wide", "long", "72340172838076673L"),
    ] {
        src.push_str(
            &template
                .replace("CLASS", name)
                .replace("TYPE", ty)
                .replace("PATTERN", pattern),
        );
    }
    run(&src, "819\n819\n819\n819\n");
}

#[test]
fn workers_move_whole_words_between_aliases_and_preserve_floating_bits() {
    let source = r#"using System;
using System.Threading.Tasks;
long[] words = [1L,2L,3L,4L,5L];
double[] reals = [1.5, 2.25, 3.75];
var job = Task.Run(() => Probe.Move(words, words, reals));
Console.WriteLine(job.Result);
Console.WriteLine(words[2]);
Console.WriteLine(words[4]);
Console.WriteLine(reals[0] == 2.25 && reals[1] == 3.75 && reals[2] == 0.0);
static class Probe {
    public static long Move(long[] a, long[] b, double[] d) {
        a.AsSpan(0, 4).CopyTo(b.AsSpan(1));
        var v = b.AsSpan();
        long last = v[4];
        v.Slice(2).Fill(8589934593L);
        d.AsSpan(1).CopyTo(d);
        d.AsSpan(2).Clear();
        return last;
    }
}"#;
    run(source, "4\n8589934593\n8589934593\nTrue\n");
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    let out = compiler(dir.path())
        .args(["emit-ir", "Program.csxx"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let ir = String::from_utf8(out.stdout).unwrap();
    assert!(ir.contains("load atomic i64, ptr"));
    assert!(ir.contains("store atomic i64 "));
    assert!(ir.contains("store atomic double "));
}

#[test]
fn sliced_owner_stays_live_across_index_rhs_and_argument_collections() {
    run(
        r#"using System;
long[] values = [1L, 4294967297L, 3L];
var view = values.AsSpan().Slice(1, 2);
values = null;
view[Read.Pressure()] += Read.Pressure() + 10;
Console.WriteLine(Read.First(view.Slice(0), Read.Pressure()));
ReadOnlySpan<long> more = new long[] { 99L, 100L };
more.CopyTo(view.Slice(Read.Pressure()));
Console.WriteLine(view[1]);
static class Read {
    public static int Pressure() {
        int n = 0;
        for (int i = 0; i < 8; i++) {
            int[] trash = new int[16384];
            n += trash[0];
        }
        return n;
    }
    public static T First<T>(ReadOnlySpan<T> view, int offset) => view[offset];
}"#,
        "4294967307\n100\n",
    );
}

#[test]
fn stack_cost_is_in_bytes_and_rejected_shapes_never_lower() {
    let dir = tempdir().unwrap();
    for (source, code) in [
        ("Span<long> x = stackalloc long[2049];", "CSXX2029"),
        ("Span<int> x = stackalloc int[int.MaxValue];", "CSXX2029"),
        ("Span<bool> bits = stackalloc byte[4];", "CSXX2029"),
        (
            "Console.WriteLine(1); static class Bad { public static int Count<T>() { Span<T> v = stackalloc T[2]; return v.Length; } }",
            "CSXX2029",
        ),
        (
            "Span<double> a = stackalloc double[2048]; Span<float> b = stackalloc float[4096]; Span<int> c = stackalloc int[0];",
            "CSXX2029",
        ),
        ("Span<int> x = new uint[1];", "CSXX2003"),
        (
            "Span<int> x = new int[1]; x.CopyTo(new uint[1]);",
            "CSXX2003",
        ),
        ("ReadOnlySpan<int> x = new int[1]; x[0] = 4;", "CSXX2028"),
        ("Span<string> x = default;", "CSXX2028"),
        (
            "Span<Item> x = default; ref struct Item { public int Id; }",
            "CSXX2028",
        ),
        (
            "int[] a = [1]; var x = a.AsSpan(); Console.WriteLine(x.Data);",
            "CSXX2028",
        ),
        (
            "Console.WriteLine(1); class Box<T> { public Span<T> Data; }",
            "CSXX2028",
        ),
        (
            "Console.WriteLine(1); static class Bad { public static Span<T> Leak<T>(scoped Span<T> x) => x; }",
            "CSXX2028",
        ),
        (
            "ReadOnlySpan<int> x = new int[1]; await Task.Delay(1); Console.WriteLine(x[0]);",
            "CSXX2028",
        ),
        (
            "Span<int> x = stackalloc int[1]; var f = Task.Run(() => x[0]);",
            "CSXX2028",
        ),
        (
            "var y = Bad.Id<string>(); static class Bad { public static int Id<T>() { Span<T> v = default; return v.Length; } }",
            "CSXX2028",
        ),
    ] {
        fs::write(
            dir.path().join("Program.csxx"),
            format!("using System; using System.Threading.Tasks;\n{source}"),
        )
        .unwrap();
        let result = compiler(dir.path())
            .args(["check", "Program.csxx"])
            .output()
            .unwrap();
        assert!(
            result.status.code() == Some(1)
                && String::from_utf8_lossy(&result.stderr).contains(code),
            "{source}\nExpected {code}, got {result:?}"
        );
    }
    assert!(!dir.path().join("bin").exists());
}
