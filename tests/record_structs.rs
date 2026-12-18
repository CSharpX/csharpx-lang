//! Positional record structs share the value layout and GC map of structs.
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
        let stderr = String::from_utf8_lossy(&result.stderr);
        let collections = stderr
            .split_whitespace()
            .find_map(|s| s.strip_prefix("collections=")?.parse::<usize>().ok())
            .unwrap();
        minimum = minimum.min(collections);
    }
    minimum
}

#[test]
fn copies_printing_dictionary_keys_and_deconstruction_match_csharp() {
    run_both(
        include_str!("compatibility/match/record_struct_mutable.csxx"),
        "2\n3\nTrue\nTrue\nTrue\nTrue\n3\nalpha2\nalpha3\nPoint { Name = alpha, X = 2 }\nPoint { Name = , X = 0 }\n7\n",
    );
    run_both(
        include_str!("compatibility/match/record_struct_readonly.csxx"),
        "Item { Id = 3, Flag = True, Name = p }\nItem { Id = 3, Flag = False, Name = p }\n3 False p\nTrue\nEmpty { }\nTrue\n",
    );
    run_both(
        include_str!("compatibility/match/record_struct_numbers.csxx"),
        "True\nTrue\nTrue\n12\nTrue\nTrue\nTrue\n",
    );
    run_both(
        include_str!("compatibility/match/record_struct_evaluation.csxx"),
        "Ticket { Left = 2, Right = 1 }\nTicket { Left = 3, Right = 2 }\n4 1\n1\n0\n",
    );
}

#[test]
fn instance_calls_read_storage_after_arguments_but_operators_take_snapshots() {
    let source = include_str!("compatibility/match/record_struct_receiver.csxx");
    let expected = "True\nFalse\nTrue\n1\nTrue\nFalse\nTrue\n8 written\n";
    run_both(source, expected);
    run_both(&source.replace("readonly record", "record"), expected);
}

#[test]
fn generated_strings_in_copied_values_survive_async_frames_and_closures() {
    let collections = run_both(
        r#"using System;
using System.Threading.Tasks;
using System.Collections.Generic;
var list = new List<Data>();
var dict = new Dictionary<Data, string>();
for (int i = 0; i < 15; i++) {
    var source = new Data("item-" + i, i);
    var copy = source with { Id = i + 1 };
    list.Add(copy);
    dict.Add(source, copy.Name);
    await Task.Delay(1);
    var (label, id) = copy;
    Func<string> fn = () => label + id;
    if (fn() != "item-" + i + (i + 1)) return 1;
    if (source.Name != copy.Name || source.Id + 1 != id) return 2;
}
for (int i = 0; i < list.Count; i++) {
    var original = list[i] with { Id = i };
    if (dict[original] != list[i].Name || !original.Equals(new Data("item-" + i, i))) return 3;
}
Console.WriteLine(list[14].ToString());
return 0;
readonly record struct Data(string Name, int Id);
"#,
        "Data { Name = item-14, Id = 15 }\n",
    );
    assert!(collections > 10, "only {collections} stress collections");
}

#[test]
fn arrays_generic_copies_and_temporaries_keep_independent_properties() {
    run_both(
        r#"using System;
var values = new Row[3];
values[0] = new Row("left", 1);
values[1] = Helpers.Echo(values[0]);
Helpers.Bump(ref values[1]);
values[1].Label = "right";
int n = 0;
Console.WriteLine(values[n++].ToString());
Console.WriteLine(values[n++].ToString());
Console.WriteLine(values[n] == Helpers.Zero<Row>());
if (Helpers.StructZero<Row>() != values[n]) return 1;
Console.WriteLine(values[n++] != null);
Console.WriteLine(n);
var original = new Wrapper { Item = values[1] };
var copy = original;
copy.Item.Id += 40;
Console.WriteLine(original.Item.Id);
Console.WriteLine(copy.Item.Id);
return 0;
record struct Row(string? Label, int Id);
struct Wrapper { public Row Item; }
static class Helpers {
    public static T Echo<T>(T item) => item;
    public static T Zero<T>() where T : new() => new T();
    public static T StructZero<T>() where T : struct => new T();
    public static void Bump(ref Row value) { value.Id++; }
}
"#,
        "Row { Label = left, Id = 1 }\nRow { Label = right, Id = 2 }\nTrue\nTrue\n3\n2\n42\n",
    );
}

#[test]
fn reject_invalid_mutation_aliasing_and_unsupported_shapes() {
    let dir = tempfile::tempdir().unwrap();
    for (source, diagnostic) in [
        (
            "var r = F.New<R>(); record struct R(int Id); static class F { public static T New<T>() where T : class, new() => new T(); }",
            "CSXX2014",
        ),
        (
            r#"using System.Text.Json; var r = JsonSerializer.Deserialize<R>("{}"); record struct R(uint Id);"#,
            "CSXX2023",
        ),
        (
            "using System.Text.Json; var s = JsonSerializer.Serialize(new R(1u)); record struct R(uint Id);",
            "CSXX2003",
        ),
        (
            "using System.Text.Json; var e = JsonSerializer.SerializeToElement(new R(1u)); record struct R(uint Id);",
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/record_struct_init.csxx"),
            "CSXX2017",
        ),
        (
            include_str!("compatibility/reject/record_struct_property_ref.csxx"),
            "CSXX2017",
        ),
        (
            include_str!("compatibility/reject/record_struct_arity.csxx"),
            "CSXX2008",
        ),
        (
            include_str!("compatibility/reject/record_struct_copy.csxx"),
            "CSXX2017",
        ),
        (
            include_str!("compatibility/reject/record_struct_nominal.csxx"),
            "CSXX2007",
        ),
        (
            "var r = new R(1); F.M(ref r.X); record struct R(int X); class F { public static void M(ref int x) {} }",
            "CSXX2017",
        ),
        (
            "var r = new R(1); var bad = r with { X = 2, X = 3 }; record struct R(int X);",
            "CSXX2002",
        ),
        (
            "var r = new R(1); r.Deconstruct(out long n); record struct R(int X);",
            "CSXX2021",
        ),
        (
            "var r = new Empty(); r.Deconstruct(); record struct Empty();",
            "CSXX2008",
        ),
        (
            "var r = new R(1); r.Deconstruct(out _, out _); record struct R(int X);",
            "CSXX2008",
        ),
        (
            "var r = new R(1); r.Name = 3; record struct R(int X);",
            "CSXX2010",
        ),
        ("var r = new R(1); record struct R(bool X);", "CSXX2003"),
        ("R r = null; record struct R(int X);", "CSXX2003"),
        ("return; sealed record struct R(int X);", "CSXX1003"),
        ("return; readonly record R(int X);", "CSXX1003"),
        ("return; record struct R(int X, int X);", "CSXX2002"),
        ("return; record struct R(int X, int set_X);", "CSXX2002"),
        ("return; record struct R(int Deconstruct);", "CSXX2002"),
        ("return; record struct R(int Clone);", "CSXX2002"),
        ("return; record struct R(ref int X);", "CSXX1002"),
        ("return; record struct R(int[] Data);", "CSXX1002"),
        ("return; record struct R<T>(T Data);", "CSXX1002"),
        (
            "return; record struct R(int X) : I; interface I {}",
            "CSXX1002",
        ),
        (
            "return; record struct R(int X) { public int Y; }",
            "CSXX1002",
        ),
    ] {
        fs::write(dir.path().join("Bad.csxx"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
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
fn numeric_layout_matches_a_plain_struct_and_rejects_managed_fields() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Layout.csxx"),
        "return; readonly record struct Packet(byte Kind, long Id); struct Plain { public byte Kind; public long Id; } record struct Text(string Name);").unwrap();
    let probe = |name: &str| {
        Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["abi", "Layout.csxx", "--struct", name])
            .output()
            .unwrap()
    };
    let read = |name: &str| {
        let result = probe(name);
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let packet = read("Packet");
    let plain = read("Plain");
    for key in ["size", "alignment", "fields"] {
        assert_eq!(packet[key], plain[key], "{key}");
    }
    let rejected = probe("Text");
    assert_eq!(rejected.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("CSXX2011"),
        "{rejected:?}"
    );
}

#[test]
fn symbols_describe_properties_constructors_and_generated_members() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Types.csxx"),
        "namespace Data; public readonly record struct R(int Id, string @this); record struct Cell(int Count);").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["symbols", "Types.csxx"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let rows: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
    let find = |name: &str| rows.iter().find(|r| r["name"] == name).unwrap();
    assert_eq!(find("R")["kind"], "struct");
    assert_eq!(find("R")["namespace"], "Data");
    assert_eq!(find("R")["record"], true);
    assert_eq!(find("R")["readonly"], true);
    assert_eq!(find("this")["kind"], "property");
    assert_eq!(find("this")["setter"], "init");
    assert_eq!(find("Count")["setter"], "public");
    let constructors: Vec<_> = rows
        .iter()
        .filter(|row| row["kind"] == "constructor" && row["owner"] == "R")
        .collect();
    assert_eq!(constructors.len(), 2);
    assert_eq!(constructors[0]["params"][1]["name"], "this");
    assert_eq!(constructors[1]["params"].as_array().unwrap().len(), 0);
    assert_eq!(find("Deconstruct")["params"][0]["type"], "out int");
    assert_eq!(find("Equals")["params"][0]["type"], "R");
    assert_eq!(find("GetHashCode")["type"], "int");
    assert_eq!(find("ToString")["type"], "string");
}
