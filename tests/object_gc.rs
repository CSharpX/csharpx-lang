//! End-to-end object identity, initialization order and precise tracing.
use std::{env::consts::EXE_SUFFIX, fs, path::PathBuf, process::Command};

fn build(source: &str, release: bool) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Objects.csxx"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["build", "Objects.csxx"])
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let profile = if release { "Release" } else { "Debug" };
    let binary = dir
        .path()
        .join(format!("bin/{profile}/Objects{EXE_SUFFIX}"));
    (dir, binary)
}

fn run_both_profiles(source: &str, stress: bool, expected: &str) -> [String; 2] {
    [false, true].map(|release| {
        let (_dir, binary) = build(source, release);
        let output = Command::new(binary)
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
        String::from_utf8(output.stderr).unwrap()
    })
}

fn stat(stats: &str, key: &str) -> usize {
    stats
        .split_whitespace()
        .filter_map(|field| field.split_once('='))
        .find(|(name, _)| *name == key)
        .unwrap_or_else(|| panic!("missing {key}: {stats}"))
        .1
        .parse()
        .unwrap()
}

#[test]
fn deconstructed_locals_survive_loop_iterations_and_await() {
    let source = r#"using System;
using System.Collections.Generic;
using System.Threading.Tasks;
var fns = new List<Func<string>>();
var rows = new List<Entry>();
for (int i = 0; i < 12; i++) rows.Add(new Entry("item" + i, i * 2));
foreach (var (name, count) in rows) {
    await Task.Delay(1);
    fns.Add(() => name + "=" + count);
}
var (first, _) = rows[0];
rows.Clear();
await Task.Delay(1);
Console.WriteLine(first);
Console.WriteLine(fns[1]());
Console.WriteLine(fns[11]());
record Entry(string Name, int Count);
"#;
    for stats in run_both_profiles(source, true, "item0\nitem1=2\nitem11=22\n") {
        assert!(stat(&stats, "collections") >= 12, "{stats}");
    }
}

#[test]
fn dictionary_pairs_trace_nested_values_and_support_aliasing() {
    let source = include_str!("compatibility/match/pair_unpack.csxx");
    run_both_profiles(source, true, "40\nWest7\nWest 07\n8\n2\n2\n");
}

#[test]
fn struct_copy_keeps_snapshot_and_earlier_fields_across_await() {
    let source = r#"using System;
using System.Threading.Tasks;
for (int i = 0; i < 10; i++) {
    var copy = Create.Make(i) with {
        Label = "value" + i,
        Count = await Create.Next(i)
    };
    Console.WriteLine(copy.Child.Text + copy.Label + copy.Count);
}
struct Entry { public Child Child; public string Label; public int Count; }
class Child { public required string Text { get; init; } }
static class Create {
    public static Entry Make(int i) =>
        new Entry { Child = new Child { Text = "child" + i } };
    public static async Task<int> Next(int i) {
        await Task.Delay(1);
        return i + 1;
    }
}
"#;
    let expected: String = (0..10)
        .map(|i| format!("child{i}value{i}{}\n", i + 1))
        .collect();
    for stats in run_both_profiles(source, true, &expected) {
        assert!(stat(&stats, "collections") >= 10, "{stats}");
    }
}

#[test]
fn record_copy_traces_inherited_and_replaced_values_across_suspension() {
    let source = r#"using System;
using System.Threading.Tasks;
var original = new Pair("left" + args.Length, "right" + args.Length, 0);
var current = original;
for (int i = 1; i <= 12; i++) {
    current = current with { Left = "step" + i, Number = await Work.Step(i) };
}
Console.WriteLine(original.ToString());
Console.WriteLine(current.ToString());
Console.WriteLine((current with { }) == current);
Console.WriteLine(new Empty() == (new Empty() with { }));
record Pair(string Left, string Right, int Number);
record Empty();
static class Work {
    public static async Task<int> Step(int i) {
        await Task.Delay(1);
        return i;
    }
}
"#;
    let expected = "Pair { Left = left0, Right = right0, Number = 0 }\nPair { Left = step12, Right = right0, Number = 12 }\nTrue\nTrue\n";
    for stats in run_both_profiles(source, true, expected) {
        assert!(stat(&stats, "collections") >= 12, "{stats}");
    }
}

#[test]
fn positional_records_keep_keys_and_strings_alive_during_dictionary_growth() {
    let source = r#"using System;
using System.Collections.Generic;
var map = new Dictionary<Key, int>();
for (int i = 0; i < 48; i++) {
    map.Add(new Key(i, "key" + i), i);
}
int sum = 0;
for (int i = 47; i >= 0; i--) {
    sum += map[new Key(i, "key" + i)];
}
Console.WriteLine(sum);
var missing = new Key(1, null);
Console.WriteLine(missing == new Key(1, null));
Console.WriteLine(missing.ToString());
Console.WriteLine(new Plain() != new Plain());
Console.WriteLine(new Empty() == new Empty());
Console.WriteLine(new Empty().ToString());
Console.WriteLine(new Escaped(42).@this);
record Key(int Id, string? Name);
class Plain {}
record Empty();
record Escaped(int @this);
"#;
    let expected = "1128\nTrue\nKey { Id = 1, Name =  }\nTrue\nTrue\nEmpty { }\n42\n";
    for stats in run_both_profiles(source, true, expected) {
        assert!(stat(&stats, "collections") >= 48, "{stats}");
    }
}

const CYCLES: &str = r#"using System;
var root = new Cell();
Console.WriteLine(root.Children == null && root.Length == 0 &&
                  !root.Data.Ready && root.Data.Parent == null && root.Data.Message == null);
root.Children = new Cell[1];
Console.WriteLine(root.Children[0] == null);
root.Children[0] = new Cell();
root.Children[0].Data.Parent = root;
root.Children[0].Data.Message = "kept" + root.Children.Length;
var handle = new Handle<Cell> { Value = root };
root = null;
for (int i = 0; i < 50000; i++) {
    var garbage = new Cell();
    garbage.Data.Parent = garbage;
}
Console.WriteLine(handle.Value.Children[0].Data.Parent == handle.Value);
Console.WriteLine(handle.Value.Children[0].Data.Message);

struct Payload {
    public bool Ready;
    public Cell Parent;
    public string Message;
}
class Cell {
    public int Length;
    public Payload Data;
    public Cell[] Children;
}
class Handle<T> { public T Value; }
"#;

#[test]
fn object_only_loop_reclaims_cycles_and_preserves_nested_graphs() {
    for stats in run_both_profiles(CYCLES, false, "True\nTrue\nTrue\nkept1\n") {
        assert!(stat(&stats, "collections") >= 2, "{stats}");
        assert!(
            stat(&stats, "reclaimed_bytes") >= 2 * 1024 * 1024,
            "{stats}"
        );
        assert!(stat(&stats, "peak_bytes") < 2 * 1024 * 1024, "{stats}");
    }
}

const ORDER: &str = r#"using System;
var empty = new Empty();
Console.WriteLine(empty == empty && empty != new Empty());
var item = new Item(Probe.Mark("L"), Probe.Mark("R")) {
    Extra = Probe.Mark("I"), Length = 7
};
Console.WriteLine(item.Length);
Console.WriteLine(item.Describe(Probe.Mark("A"), Probe.Mark("B")));
Console.WriteLine(new Item(Probe.Mark("X"), Probe.Mark("Y")).Describe(Probe.Mark("Z"), Probe.Mark("W")));
item.Name += item.Clear();
Console.WriteLine(item.Name);
Item[] items = { item };
item = null;
string result = items[0].Name += Probe.Detach(items);
Console.WriteLine(result);

class Empty {}
class Item {
    public string Name;
    public string Extra;
    public int Length;

    public Item(string left, string right) {
        this.Name = left + right;
        Probe.Collect();
        Console.Write("C");
    }
    public string Describe(string a, string b) {
        Probe.Collect();
        return this.Name + this.Extra + a + b;
    }
    public string Clear() {
        this.Name = null;
        Probe.Collect();
        return "!";
    }
}
static class Probe {
    public static void Collect() {
        for (int i = 0; i < 4; i++) {
            var ignored = new Empty();
        }
    }
    public static string Mark(string tag) {
        Console.Write(tag);
        Collect();
        return tag + 1;
    }
    public static string Detach(Item[] items) {
        items[0].Name = null;
        items[0] = null;
        Collect();
        return "?";
    }
}
"#;

#[test]
fn constructor_initializer_and_argument_temporaries_are_rooted_in_order() {
    for stats in run_both_profiles(
        ORDER,
        true,
        "True\nLRCI7\nABL1R1I1A1B1\nXYCZWX1Y1Z1W1\nL1R1!\nL1R1!?\n",
    ) {
        assert!(stat(&stats, "collections") >= 40, "{stats}");
    }
}

const NULLS: &str = r#"using System;
Receiver receiver = null;
if (args[0] == "call") receiver.Empty(Probe.Step());
if (args[0] == "store") receiver.Value = Probe.Step();
if (args[0] == "compound") receiver.Value += Probe.Step();
if (args[0] == "load") Console.WriteLine(receiver.Value);

class Receiver {
    public int Value;
    public void Empty(int value) {}
}
static class Probe {
    public static int Step() {
        Console.WriteLine("step");
        return 1;
    }
}
"#;

#[test]
fn null_checks_are_ordered_even_for_empty_methods() {
    for release in [false, true] {
        let (_dir, binary) = build(NULLS, release);
        for (arg, expected) in [
            ("call", "step\n"),
            ("store", "step\n"),
            ("compound", ""),
            ("load", ""),
        ] {
            let output = Command::new(&binary).arg(arg).output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{arg}: {output:?}");
            assert_eq!(output.stdout, expected.as_bytes(), "{arg}: {output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("null object reference"),
                "{arg}: {output:?}"
            );
        }
    }
}

const INTERFACES: &str = r#"using System;
IRender[] views = {
    new Left(), new Right(), new Label<int> { Text = "held" + 1 }
};
Console.WriteLine(views[0].Render("!"));
Console.WriteLine(views[1].Render("!"));
int matches = 0;
for (int i = 0; i < 30; i++) {
    if (views[i % 3].Render("!") == "held1!") matches++;
}
Console.WriteLine(matches);
Console.WriteLine(Factory.Make(7).Render(Factory.Make(8).Render("!")));

interface IRender {
    string Render(string suffix);
}
class Left : IRender {
    public string Render(string suffix) => "left" + suffix;
}
class Right : IRender {
    public string Render(string suffix) => "right" + suffix;
}
class Label<T> : IRender {
    public string Text;
    public string Render(string suffix) {
        for (int n = 0; n < 5; n++) {
            IRender transient = new Left();
        }
        return this.Text + suffix;
    }
}
static class Factory {
    public static IRender Make(int i) => new Label<string> { Text = "item" + i };
}
"#;

#[test]
fn dispatch_keeps_concrete_fields_and_temporary_interface_receivers_alive() {
    // Only the interface array roots the first label. A nested dispatch
    // collects while the outer call's receiver exists solely as a temporary.
    for stats in run_both_profiles(INTERFACES, true, "left!\nright!\n10\nitem7item8!\n") {
        assert!(stat(&stats, "collections") >= 60, "{stats}");
    }
}
