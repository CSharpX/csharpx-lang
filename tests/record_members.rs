//! Native regression tests for custom members on positional records.
use serde_json::Value;
use std::{fs, process::Command};

fn run_both(source: &str, expected: &str) -> usize {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    let mut minimum = usize::MAX;
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Program.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_GC_STATS", "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{profile:?}: {result:?}");
        assert_eq!(
            result.stdout,
            expected.as_bytes(),
            "{profile:?}: {result:?}"
        );
        let collections = String::from_utf8_lossy(&result.stderr)
            .split_whitespace()
            .find_map(|s| s.strip_prefix("collections=")?.parse::<usize>().ok())
            .unwrap();
        minimum = minimum.min(collections);
    }
    minimum
}

#[test]
fn custom_methods_and_getters_coexist_with_generated_members() {
    run_both(
        include_str!("compatibility/match/record_member_class.csxx"),
        "21\ntea=23\ntea=25\nLine { Product = tea, Quantity = 5, Unit = 7, Total = 35, Due = 38 }\nTrue\n8\ntea37\n",
    );
    run_both(
        include_str!("compatibility/match/record_member_struct.csxx"),
        "Counter { Count = 5, Doubled = 10 }\n4\n7\n[tea]\n3\n",
    );
}

#[test]
fn struct_calls_root_the_owner_and_distinguish_locations_from_copies() {
    // Reset drops the last source reference to the array while its first
    // element serves as the receiver. Bump mutates the next receiver by ref.
    let collections = run_both(
        r#"using System;
using System.Threading.Tasks;

var entries = new[] { new Entry("source-" + 1, 2) };
Console.WriteLine(entries[0].Append(Swap.Reset(ref entries)));
Console.WriteLine(entries[0].Value);
Console.WriteLine(entries[0].Append(Swap.Bump(ref entries[0])));
await Task.Delay(1);
Console.WriteLine(entries[0].Value);
Console.WriteLine(entries[0].Next);
Console.WriteLine(entries[0].Number);
var box = new Box();
box.Entry.Append("copy");
box.Field.Append("kept");
box.Frozen.Append("copy");
Console.WriteLine(box.Entry.Value);
Console.WriteLine(box.Field.Value);
Console.WriteLine(box.Frozen.Value);
Console.WriteLine(new Entry("temp", 1).Append("ok"));

record struct Entry(string Value, int Number)
{
    public int Next { get { Number++; return Number; } }
    public string Append(string s) {
        Value += s;
        Number++;
        return Value;
    }
}

class Box {
    public Entry Entry { get; set; }
    public Entry Field;
    public readonly Entry Frozen;
    public Box() {
        Entry = new Entry("property", 1);
        Field = new Entry("field", 2);
        Frozen = new Entry("readonly", 3);
    }
}

static class Swap {
    public static string Reset(ref Entry[] entries) {
        entries = new[] { new Entry("new", 7) };
        string s = "-";
        for (int i = 0; i < 30; i++) s = "-" + i;
        return s;
    }
    public static string Bump(ref Entry entry) {
        entry.Value += "-late";
        return "-ok";
    }
}
"#,
        "source-1-29\nnew\nnew-late-ok\nnew-late-ok\n9\n9\nproperty\nfieldkept\nreadonly\ntempok\n",
    );
    assert!(collections > 10, "only {collections} stress collections");
}

#[test]
fn lambdas_can_capture_an_explicit_struct_copy_and_use_record_properties_in_linq() {
    run_both(
        r#"using System;
using System.Linq;

var item = new Ticket(3);
var read = item.Getter();
Console.WriteLine(read());
Console.WriteLine(item.ToString());
var rows = new[] { new Row(2), new Row(3) };
Console.WriteLine(rows.Select(x => x.Double).Sum());
var get = rows[1].Make();
rows[1].Id = 5;
Console.WriteLine(get());
Console.WriteLine(rows[1].Double);

record Ticket(int Id) {
    private int Value => Id + 2;
    public Func<int> Getter() => () => Value;
    public override string ToString() => "Ticket " + Value;
}

record struct Row(int Id) {
    public int Double => Id * 2;
    public Func<int> Make() {
        var copy = this;
        return () => copy.Double;
    }
}
"#,
        "5\nTicket 5\n10\n6\n10\n",
    );
}

#[test]
fn custom_members_respect_access_mutability_and_reserved_names() {
    let dir = tempfile::tempdir().unwrap();
    for (source, diagnostic) in [
        (
            include_str!("compatibility/reject/record_member_private.csxx"),
            "CSXX2017",
        ),
        (
            include_str!("compatibility/reject/record_member_write.csxx"),
            "CSXX2010",
        ),
        ("return; record R(int X) { public int X => 1; }", "CSXX2002"),
        (
            "return; record R(int X) { public int Y => X; public int Y() => X; }",
            "CSXX2002",
        ),
        (
            "return; record R(int X) { public int Y => X; public int Y => 1; }",
            "CSXX2002",
        ),
        (
            "return; record R(int X) { public int get_X() => 0; }",
            "CSXX2002",
        ),
        (
            "return; record R(int X) { public int get_Y() => 0; private int Y => 0; }",
            "CSXX2002",
        ),
        (
            "return; record R(int X) { public int GetHashCode() => 0; }",
            "CSXX2002",
        ),
        (
            "return; record R(int X) { public int Extra { get; init; } }",
            "CSXX1002",
        ),
        (
            "return; record R(int X) { public static required int Extra; }",
            "CSXX1003",
        ),
        (
            "return; record R(int X) { public static string Extra; }",
            "CSXX2027",
        ),
        (
            "return; record R(int X) { public void Reset() { X = 1; } }",
            "CSXX2017",
        ),
        (
            "return; record struct R(int X) { public static int Read() => X; }",
            "CSXX2017",
        ),
        (
            "return; readonly record struct R(int X) { public void Reset() { this.X = 0; } }",
            "CSXX2017",
        ),
        (
            "using System; return; record struct R(int X) { public Func<int> Getter() => () => X; }",
            "CSXX2025",
        ),
        (
            "using System; return; record struct R(int X) { public Func<int> Getter() => () => this.X; }",
            "CSXX2025",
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
            String::from_utf8_lossy(&result.stderr).contains(diagnostic),
            "{source}: {result:?}"
        );
    }
}

#[test]
fn symbols_publish_source_names_without_private_method_tables() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Types.csxx"),
        r#"namespace Data;
record struct Packet<T>(T Data) {
    public T View => Data;
    public bool Empty() => false;
    public override string ToString() => "packet";
}
record Line(int X) {
    private int Fee => X;
    public override string ToString() => "line";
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
    assert_eq!(find("View")["kind"], "property");
    assert_eq!(find("View")["owner"], "Packet");
    assert_eq!(find("View")["setter"], "readonly");
    assert_eq!(find("View")["type"], "T");
    assert_eq!(find("Empty")["owner"], "Packet");
    assert_eq!(find("Fee")["public"], false);
    assert_eq!(rows.iter().filter(|r| r["name"] == "ToString").count(), 2);
    assert_eq!(find("ToString")["owner"], "Packet");
    assert_eq!(find("ToString")["line"], 5);
    for marker in ["#members", "#get_", "#other"] {
        assert!(!String::from_utf8_lossy(&result.stdout).contains(marker));
    }
}
