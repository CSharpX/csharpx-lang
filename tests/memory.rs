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
fn wide_methods_keep_direct_references_in_a_fixed_frame_prefix() {
    let mut source = String::from(
        r#"using System;
Console.WriteLine(Probe.Run("arg" + args.Length));
struct Box { public string Value; }
static class Probe {
    public static void Tick() {
        for (int i=0;i<3;i++) {
            var junk=new string[8];
            junk[0]="temp" + i;
        }
    }
    public static void Refresh(ref string slot, out string other) {
        slot="ref" + slot.Length;
        other="out" + slot.Length;
        Tick();
    }
    public static string Run(string arg) {
        string addressable = "a" + arg;
        Box box = new Box { Value = "box" + arg };
        string[] array = new string[] { "array" + arg };
"#,
    );
    for i in 0..32 {
        source.push_str(&format!("string s{i} = \"{i}:\" + arg; Tick();\n"));
    }
    source.push_str(
        r#"
        Refresh(ref addressable, out string produced);
        try {
            s15 = "new" + s15;
            Tick();
            return arg + s0 + s15 + s31 + array[0] + box.Value + addressable + produced;
        } finally { Tick(); }
    }
}"#,
    );
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Wide.csxx"), &source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["emit-ir", "Wide.csxx"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let ir = String::from_utf8(output.stdout).unwrap();
    let direct = ir
        .lines()
        .filter(|l| l.starts_with("  %slot") && l.contains("getelementptr ptr, ptr %gc.frame"))
        .count();
    assert!(direct >= 34, "only {direct} frame slots");
    // Spilling every direct local at each Tick would need over 1,000 entries.
    assert!(ir.matches("getelementptr ptr, ptr %gc.frame").count() < 500);
    for release in [false, true] {
        let stats = run(
            &source,
            release,
            true,
            "arg10:arg1new15:arg131:arg1arrayarg1boxarg1ref5out4\n",
        );
        assert!(stats["collections"] >= 32, "{stats:?}");
    }
}

#[test]
fn direct_roots_survive_coroutine_suspension_and_exception_cleanup() {
    let source = r#"using System;
using System.Threading.Tasks;
string a = "a" + args.Length;
string b = "b" + args.Length;
string c = "c" + args.Length;
string d = "d" + args.Length;
string e = "e" + args.Length;
string f = "f" + args.Length;
string g = "g" + args.Length;
string h = "h" + args.Length;
string i = "i" + args.Length;
try {
    try {
        await Task.Delay(1);
        throw new Exception("thrown" + args.Length);
    } finally {
        for (int n = 0; n < 5; n++) {
            var scratch = new int[24];
            scratch[0] = n;
        }
        Console.WriteLine(a+b+c+d);
    }
} catch (Exception error) { Console.WriteLine(error.Message); }
await Task.Delay(1);
Console.WriteLine(e+f+g+h+i);
"#;
    for release in [false, true] {
        run(source, release, true, "a1b1c1d1\nthrown1\ne1f1g1h1i1\n");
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
