//! Closed positional records use the normal native layouts and GC roots.
use serde_json::{Value, json};
use std::{fs, process::Command};

fn run(source: &str, stdout: &str) -> usize {
    let work = tempfile::tempdir().unwrap();
    fs::write(work.path().join("Program.csxx"), source).unwrap();
    let mut minimum = usize::MAX;
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(work.path())
            .args(["run", "Program.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_GC_STATS", "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{profile:?}: {result:?}");
        assert_eq!(result.stdout, stdout.as_bytes(), "{profile:?}: {result:?}");
        let collections = String::from_utf8_lossy(&result.stderr)
            .split_whitespace()
            .find_map(|s| s.strip_prefix("collections=")?.parse::<usize>().ok())
            .unwrap();
        minimum = minimum.min(collections);
    }
    minimum
}

#[test]
fn class_and_struct_specializations_preserve_nominal_identity_and_source_names() {
    run(
        include_str!("compatibility/match/generic_record_class.csxx"),
        "Entry { Key = cat, Value = 7 }\ncat9\nTrue\nTrue\nTrue\nTrue\nfound\nTrue\nLabel { Text =  }\n",
    );
    run(
        include_str!("compatibility/match/generic_record_struct.csxx"),
        "Row { Value = first, Id = 2 }\nRow { Value = second, Id = 3 }\nfirst2\nsecond3\nPoint { X = 4, Y = 6 }\nTrue\nTrue\nTrue\nRow { Value = High, Id = 3 }\n",
    );
}

#[test]
fn custom_members_follow_the_closed_receiver_and_annotation_rules() {
    run(
        include_str!("compatibility/match/generic_record_members.csxx"),
        "Row { Value = 1, Mirror = 1 }\nRow { Value = ok, Mirror = ok }\n4\nBox { Value = , Mirror =  }\nRow { Value = , Mirror =  }\n",
    );
}

#[test]
fn generic_code_preserves_identity_comparison_and_typed_equality() {
    run(
        r#"using System;
var a = new Box<string>("x");
var b = a with { };
Console.WriteLine(a == b);
Console.WriteLine(Compare.Same(a, b));
Console.WriteLine(Compare.Same(a, a));
Console.WriteLine(Compare.Typed(a, b));
Console.WriteLine(new Marker<Box<string>>(2).ToString());
Console.WriteLine(new Marker<bool>(3).ToString());
record Box<other>(other Value);
record Marker<T>(int Id);
static class Compare {
    public static bool Same<T>(T left, T right) where T : class => left == right;
    public static bool Typed<T>(Box<T> left, Box<T> right) => left == right;
}
"#,
        "True\nFalse\nTrue\nTrue\nMarker { Id = 2 }\nMarker { Id = 3 }\n",
    );
}

#[test]
fn specialized_strings_survive_generic_array_and_dictionary_copies_across_await() {
    let collections = run(
        r#"using System;
using System.Collections.Generic;
using System.Threading.Tasks;
var items = new Label<string>[12];
var map = new Dictionary<Key<string>, Label<string>>();
for (int i = 0; i < items.Length; i++) {
    var key = new Key<string>("key-" + i, i);
    var entry = new Label<string>("value-" + i, i);
    items[i] = entry with { Number = i + 1 };
    map.Add(key, entry);
    await Task.Delay(1);
    if (map[new Key<string>("key-" + i, i)] != entry) return 1;
}
for (int i = 0; i < items.Length; i++) {
    var key = new Key<string>("key-" + i, i);
    var (text, number) = map[key];
    if (text != items[i].Value || number + 1 != items[i].Number) return 2;
}
Console.WriteLine(items[11].ToString());
return 0;
readonly record struct Key<T>(T Value, int Number);
record Label<T>(T Value, int Number);
"#,
        "Label { Value = value-11, Number = 12 }\n",
    );
    assert!(collections > 10, "only {collections} stress collections");
}

#[test]
fn invalid_open_and_closed_records_are_rejected_before_codegen() {
    let work = tempfile::tempdir().unwrap();
    for (source, diagnostic) in [
        (
            "var r = new R<int>(null); record struct R<T>(T? X);",
            "CSXX2003",
        ),
        (
            "var r = new R<int>(1); record R<T>(T? X) where T : struct;",
            "nullable value types",
        ),
        (
            "return; record struct R<T>(T? X) where T : struct;",
            "nullable value types",
        ),
        (
            "return; record struct R<T>(T Value) { public int Read() => this.Value; }",
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/generic_record_constraint.csxx"),
            "CSXX2014",
        ),
        (
            include_str!("compatibility/reject/generic_record_init.csxx"),
            "CSXX2017",
        ),
        (
            include_str!("compatibility/reject/generic_record_nominal.csxx"),
            "CSXX2007",
        ),
        ("return; record R<T, T>(T X);", "CSXX2014"),
        ("return; record struct R<T>(T T);", "CSXX2002"),
        (
            "var r = new R(1); record R<T>(T X);",
            "requires explicit type arguments",
        ),
        (
            "var r = new R<int, int>(1); record struct R<T>(T X);",
            "CSXX2014",
        ),
        (
            "var r = new R<string>(1); record struct R<T>(T X);",
            "CSXX2003",
        ),
        (
            "var r = new R<int>(2); record R<T>(T X) where T : class;",
            "CSXX2014",
        ),
        (
            "var r = new R<C[]>(new C[1]); class C {} record R<T>(T Value);",
            "record property 'R.Value'",
        ),
        (
            "var r = new R<C>(new C()); class C {} record struct R<T>(T X);",
            "record property 'R.X'",
        ),
        (
            "var r = new R<int>(1); r.Deconstruct(out long n); record struct R<T>(T X);",
            "CSXX2021",
        ),
        (
            "var r = new R<int>(1); r.X = 2; readonly record struct R<T>(T X);",
            "CSXX2017",
        ),
        (
            "return; record R<T>(T X); static class F { public static int Read<T>(R<T> r) => r.X; }",
            "CSXX2003",
        ),
    ] {
        fs::write(work.path().join("Bad.csxx"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(work.path())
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
fn editor_signatures_keep_open_receiver_and_parameter_names() {
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("Types.csxx"),
        "record Box<T>(T Item); readonly record struct Row<T>(T Item);",
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(work.path())
        .args(["symbols", "Types.csxx"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let rows: Vec<Value> = serde_json::from_slice(&result.stdout).unwrap();
    for owner in ["Box", "Row"] {
        let item = rows
            .iter()
            .find(|r| r["name"] == owner && r["record"] == true)
            .unwrap();
        assert_eq!(item["typeParams"], json!(["T"]));
        let find = |name: &str| {
            rows.iter()
                .find(|r| r["owner"] == owner && r["name"] == name)
                .unwrap()
        };
        assert_eq!(find("Item")["type"], "T");
        assert_eq!(
            find("Equals")["params"][0],
            json!({"type": format!("{owner}<T>"), "name": "other"})
        );
        assert_eq!(
            find("Deconstruct")["params"][0],
            json!({"type":"out T","name":"Item"})
        );
    }
}
