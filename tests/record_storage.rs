//! Constructor delegation, native record layout and storage lifetimes.
use serde_json::Value;
use std::{fs, process::Command};

fn run_both(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Program.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{profile:?}: {result:?}");
        assert_eq!(
            result.stdout,
            expected.as_bytes(),
            "{profile:?}: {result:?}"
        );
    }
}

#[test]
fn constructor_chains_and_storage_match_roslyn() {
    run_both(
        include_str!("compatibility/match/record_storage_class.csxx"),
        concat!(
            "Invoice { Item = tea, Count = 2, Fee = 3, Total = 5, Label = tea2 }\n",
            "Invoice { Item = tea, Count = 5, Fee = 3, Total = 8, Label = tea2 }\n",
            "True\nFalse\ntea2\n",
            "Invoice { Item = coffee, Count = 2, Fee = 4, Total = 6, Label = coffee2 }\n",
        ),
    );
    run_both(
        include_str!("compatibility/match/record_storage_struct.csxx"),
        concat!(
            "Entry { Value = hello, Count = 1, Snapshot = hello, Tag = 4, Sum = 6 }\n",
            "Entry { Value = hello, Count = 1, Snapshot = hello, Tag = 4, Sum = 5 }\n",
            "False\ntea2\nStamp { Id = 7, Code = 9 }\nStamp { Id = 0, Code = 0 }\n",
        ),
    );
}

#[test]
fn field_initializers_run_once_before_constructor_bodies_and_never_on_copy() {
    run_both(
        r#"using System;
var r = new Row(Tracker.Show(1), Tracker.Show(2)) { B = Tracker.Show(8) };
var s = r with { X = 10 };
Console.WriteLine(s.ToString());
Console.WriteLine(new Row().ToString());
Console.WriteLine(default(Row).ToString());
Console.WriteLine(new Escaped(12).ToString());
Console.WriteLine(new Tagged("ok").ToString());

record struct Row(int X)
{
    private int seed = Tracker.Show(X + 2);
    public int A = Tracker.Show(X + 3), B = Tracker.Show(X + 4);
    public int Total => seed + A + B;
    public Row(int x, int y) : this(x) { A = Tracker.Show(A + y); }
}
record Escaped(int @this) { public int Copy = @this + 1; }
record struct Tagged(int Id) {
    public string Name;
    public Tagged() : this(1) { }
    public Tagged(string tag) : this() => Name = tag;
}
static class Tracker {
    public static int Show(int value) { Console.WriteLine(value); return value; }
}
"#,
        concat!(
            "1\n2\n3\n4\n5\n6\n8\n",
            "Row { X = 10, A = 6, B = 8, Total = 17 }\n",
            "Row { X = 0, A = 0, B = 0, Total = 0 }\n",
            "Row { X = 0, A = 0, B = 0, Total = 0 }\n",
            "Escaped { this = 12, Copy = 13 }\nTagged { Id = 1, Name = ok }\n",
        ),
    );
}

#[test]
fn stored_references_survive_array_copies_await_and_mutation_by_reference() {
    run_both(
        r#"using System;
using System.Threading.Tasks;
var entries = new[] { new Entry<string>("one" + args.Length, await Op.Get(3)) };
var original = entries[0] with { Value = "copy" };
Op.Bump(ref entries[0].Count);
entries[0].Note.Value += "!";
var box = new Box<string>("outer", "inner" + entries[0].Count);
await Task.Delay(1);
Console.WriteLine(entries[0].Note.Value);
Console.WriteLine(entries[0].Count);
Console.WriteLine(original.Note.Value);
Console.WriteLine(original.Count);
Console.WriteLine(box.Get());
Console.WriteLine(box == new Box<string>("outer", "unused"));
Console.WriteLine(box.GetHashCode() == (box with { }).GetHashCode());

record struct Note(string Value);
record struct Entry<T>(T Value) {
    public Note Note;
    public int Count;
    public Entry(T value, int count) : this(value) {
        Count = count;
        Note = new Note("tag" + count);
    }
}
record Box<T>(T Value) {
    private readonly T hidden;
    public Box(T value, T extra) : this(value) { hidden = extra; }
    public T Get() => hidden;
}
static class Op {
    public static void Bump(ref int number) { number++; }
    public static async Task<int> Get(int value) {
        await Task.Delay(1);
        return value;
    }
}
"#,
        "tag3!\n4\ntag3\n3\ninner4\nFalse\nTrue\n",
    );
}

#[test]
fn nested_json_reads_primary_constructors_but_omits_stored_fields() {
    run_both(
        r#"using System;
using System.Text.Json;
var packet = new Packet(new[] { new Item("x", 3) }) { Status = 42 };
var json = JsonSerializer.Serialize(packet);
Console.WriteLine(json);
var copy = JsonSerializer.Deserialize<Packet>(json);
Console.WriteLine(copy.Status);
Console.WriteLine(copy.Items[0].Count);
record Packet(Item[] Items) {
    public int Status = 7;
    public Packet() : this(new Item[0]) { Status = 99; }
}
record struct Item(string Name) {
    public int Count = 1;
    public Item(string text, int count) : this(text) { Count = count; }
}
"#,
        "{\"Items\":[{\"Name\":\"x\"}]}\n7\n1\n",
    );
}

#[test]
fn struct_properties_are_defensive_copies_and_fields_have_independent_storage() {
    run_both(
        r#"using System;
var item = new Row(new State(2));
var copy = item with { };
item.Child.Increment();
item.Inner.Increment();
item.Frozen.Increment();
Console.WriteLine(item.Child.X);
Console.WriteLine(item.Inner.X);
Console.WriteLine(item.Frozen.X);
Console.WriteLine(copy.Inner.X);
record struct Row(State Child) {
    public State Inner = Child;
    public readonly State Frozen = Child;
}
record struct State(int X) { public void Increment() { X++; } }
"#,
        "2\n3\n2\n2\n",
    );
}

#[test]
fn invalid_delegations_and_invalid_storage_access_are_diagnosed() {
    let dir = tempfile::tempdir().unwrap();
    for (source, code) in [
        (
            include_str!("compatibility/reject/record_storage_cycle.csxx"),
            "CSXX2020",
        ),
        (
            include_str!("compatibility/reject/record_storage_delegation.csxx"),
            "CSXX2020",
        ),
        (
            include_str!("compatibility/reject/record_storage_field.csxx"),
            "CSXX2017",
        ),
        (
            "return; record R(int X) { public R() : base() {} }",
            "CSXX2020",
        ),
        (
            "return; record R(int X) { public R() : this(this.X) {} }",
            "CSXX2017",
        ),
        (
            "return; record R(int X) { public R(string x) : this(x) {} }",
            "CSXX2020",
        ),
        (
            "return; record R(int X) { public R(int x) : this(x) {} }",
            "CSXX2002",
        ),
        (
            "return; record R(int X) { public R(R other) : this(other.X) {} }",
            "CSXX1002",
        ),
        (
            "return; record struct R(int X) { public R(int x, int y) : this() {} }",
            "CSXX2020",
        ),
        (
            "return; record struct R(int X) { private R() : this(1) {} }",
            "CSXX2017",
        ),
        (
            "return; record struct R(int X) { public R() : this(true) {} public R(bool a) : this() {} }",
            "CSXX2020",
        ),
        ("return; record R(R? Next);", "CSXX2002"),
        ("return; record R<T>(R<T> Next);", "CSXX2002"),
        ("return; record R(int X) { public int X; }", "CSXX2002"),
        (
            "var r = new R(new S(1)); r.Value.X++; record struct R(S Value); record struct S(int X);",
            "CSXX2017",
        ),
        (
            "return; record R(int X) { public int Y; public int Y() => X; }",
            "CSXX2002",
        ),
        (
            "return; record R(int X) { public int A = this.X; }",
            "CSXX2017",
        ),
        (
            "return; record R(int X) { private int A = X; public int B = A; }",
            "CSXX2017",
        ),
        (
            "return; record R(int X) { public int A = true; }",
            "CSXX2003",
        ),
        (
            "var r = new R(1); r.A++; record struct R(int X) { private int A; }",
            "CSXX2017",
        ),
        (
            "var r = new R(1) with { A = 3 }; record struct R(int X) { public readonly int A; }",
            "CSXX2017",
        ),
        (
            "var r = new R(1) { A = 3 }; record R(int X) { public readonly int A; }",
            "CSXX2017",
        ),
        (
            "var r = new R(1); r.A = 3; record R(int X) { private int A; }",
            "CSXX2017",
        ),
        (
            "return; readonly record struct R(int X) { public int A; }",
            "CSXX2017",
        ),
        (
            "return; record struct R(int X) { private R next; }",
            "CSXX2010",
        ),
    ] {
        fs::write(dir.path().join("Program.csxx"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Program.csxx"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{source}: {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(code),
            "{source}: {result:?}"
        );
    }
}

#[test]
fn editor_distinguishes_stored_fields_and_constructor_overloads() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Types.csxx"),
        r#"record struct Box(int Id) {
    private readonly int seed = Id + 1;
    public string Label;
    public Box() : this(4) {}
}
record Line(int Number) {
    public Line(int number, int extra) : this(number + extra) { }
}
"#,
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["symbols", "Types.csxx"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let rows: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
    let find = |name: &str| rows.iter().find(|r| r["name"] == name).unwrap();
    assert_eq!(find("Id")["kind"], "property");
    assert_eq!(find("Label")["kind"], "field");
    assert_eq!(find("seed")["kind"], "field");
    assert_eq!(find("seed")["setter"], "constructor");
    assert_eq!(find("seed")["access"], "private");
    for name in ["Box", "Line"] {
        let constructors: Vec<_> = rows
            .iter()
            .filter(|r| r["kind"] == "constructor" && r["owner"] == name)
            .collect();
        assert_eq!(constructors.len(), 2);
        assert!(constructors.iter().all(|r| r["name"] == name));
    }
    let long = rows
        .iter()
        .find(|r| r["name"] == "Line" && r["params"].as_array().is_some_and(|p| p.len() == 2))
        .unwrap();
    assert_eq!(long["params"][1]["name"], "extra");
    assert!(!String::from_utf8_lossy(&result.stdout).contains("#members"));
}
