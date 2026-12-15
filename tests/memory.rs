//! Exercise the precise collector through the same native ABI used by the CLI.
use std::{collections::HashMap, fs, process::Command};

fn run(source: &str, release: bool, stress: bool, expected: &str) -> HashMap<String, usize> {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Heap.csxx"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["run", "Heap.csxx"])
        .args(release.then_some("--release"))
        .args(["--", "hello 🚀"])
        .env("CSXX_GC_STATS", "1")
        .env("CSXX_GC_STRESS", if stress { "1" } else { "0" })
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        expected,
        "{output:?}"
    );
    let error = String::from_utf8(output.stderr).unwrap();
    error
        .lines()
        .find_map(|line| line.strip_prefix("CSharpX GC: "))
        .unwrap_or_else(|| panic!("missing collector statistics: {error}"))
        .split_whitespace()
        .map(|field| {
            let (name, count) = field.split_once('=').unwrap();
            (name.to_owned(), count.parse().unwrap())
        })
        .collect()
}

const PRESSURE: &str = r#"using System;
Console.WriteLine(Pressure.Run());

struct Node {
    public bool Active;
    public Payload Data;
}
struct Payload {
    public Node[] Next;
    public string Label;
}

static class Pressure {
    public static int Run() {
        Node[] live = new Node[1];
        live[0].Data.Next = live;
        live[0].Data.Label = "live" + live.Length;
        Payload root = live[0].Data;
        live = null;
        for (int i = 0; i < 20000; i++) {
            var nodes = new Node[64];
            nodes[0].Data.Next = nodes;
            nodes[0].Data.Label = "discard" + i;
        }
        if (root.Next[0].Data.Next != root.Next) return -1;
        if (root.Next[0].Data.Label != "live1") return -2;
        return root.Next.Length;
    }
}"#;

#[test]
fn unreachable_cycles_are_reclaimed_under_normal_pressure() {
    for release in [false, true] {
        let stats = run(PRESSURE, release, false, "1\n");
        assert!(stats["collections"] > 8, "{stats:?}");
        assert!(stats["reclaimed_bytes"] > 20 * 1024 * 1024, "{stats:?}");
        assert!(stats["peak_bytes"] < 3 * 1024 * 1024, "{stats:?}");
    }
}

#[test]
fn allocations_in_a_called_method_trigger_the_callers_poll() {
    let source = r#"string label = null;
for (int i = 0; i < 30000; i++) label = Format.Make(i);
System.Console.WriteLine(label);
static class Format {
    public static string Make(int n) => "sample" + n;
}"#;
    let stats = run(source, true, false, "sample29999\n");
    assert!(stats["collections"] >= 2, "{stats:?}");
    assert!(stats["peak_bytes"] < 2 * 1024 * 1024, "{stats:?}");
}

const ROOTS: &str = r#"using System;
int n = 7;
string[] words = { "A" + n };
words[0] += Probe.Replace(words);
Console.WriteLine(words[0]);
Console.WriteLine(Probe.Temporary(n)[Probe.Sweep(2)]);
Console.WriteLine("left" + n + Probe.Sweep(2));
Console.WriteLine(Probe.Keep(new Pair { Label = "pair" + n }, Probe.Sweep(2)));
var pairs = new[] {
    new Pair { Label = "first" + n, Count = Probe.Sweep(2) },
    new Pair { Label = "second" + n, Count = Probe.Sweep(2) }
};
var alias = pairs;
pairs = null;
string literal = "unchanged";
for (int i = 0; i < 8; i++) {
    var temporary = new int[64];
    if (i == 3) continue;
    string later = "value" + temporary.Length;
}
Console.WriteLine(alias[0].Label + alias[1].Label);
Console.WriteLine(literal);
Console.WriteLine(args[0]);

struct Pair {
    public string Label;
    public int Count;
}

static class Probe {
    public static string[] Temporary(int n) => new[] { "item" + n };
    public static string Keep(Pair p, int ignored) => p.Label;
    public static string Replace(string[] a) {
        a[0] = null;
        Sweep(3);
        return "!";
    }
    public static int Sweep(int depth) {
        string local = "deep" + depth;
        if (depth > 0) {
            int result = Sweep(depth - 1);
            if (local != "deep" + depth) return -99;
            return result;
        }
        for (int i = 0; i < 4; i++) {
            var temp = new string[2];
            temp[0] = "transient" + i;
        }
        return 0;
    }
}"#;

#[test]
fn preserve_frame_chains_aliases_and_expression_temporaries() {
    let expected = "A7!\nitem7\nleft70\npair7\nfirst7second7\nunchanged\nhello 🚀\n";
    for release in [false, true] {
        let stats = run(ROOTS, release, true, expected);
        assert!(stats["collections"] >= 25, "{stats:?}");
        assert!(stats["reclaimed_bytes"] > 0, "{stats:?}");
    }
}

#[test]
fn nonallocating_loops_skip_safepoints() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Numeric.csxx"),
        "int x = 0; for (int i = 0; i < 1000; i++) x += i; System.Console.WriteLine(x);",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["emit-ir", "Numeric.csxx"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let ir = String::from_utf8(output.stdout).unwrap();
    assert!(!ir.contains("load i32, ptr @csxx_gc_due"));
    assert!(!ir.contains("call void @csxx_gc_collect"));
    assert!(!ir.contains("%gc.frame"));
}
