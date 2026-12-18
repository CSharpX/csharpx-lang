//! Typed record equality must dispatch identically in operators, collections,
//! nested records and direct calls, including when user code allocates.
use std::{fs, process::Command};

fn run_both(source: &str, expected: &str) -> usize {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    let mut counts = vec![];
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Program.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_GC_STATS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(
            output.stdout,
            expected.as_bytes(),
            "{profile:?}: {output:?}"
        );
        counts.push(
            String::from_utf8_lossy(&output.stderr)
                .split_whitespace()
                .find_map(|s| s.strip_prefix("collections=")?.parse::<usize>().ok())
                .unwrap(),
        );
    }
    counts.into_iter().min().unwrap()
}

#[test]
fn custom_equality_classes_and_structs_match_the_reference_cases() {
    run_both(
        include_str!("compatibility/match/record_equality_class.csxx"),
        "True\n7\nTrue\n2\nupdated\ncollision\nTrue\nTrue\nTrue\n",
    );
    run_both(
        include_str!("compatibility/match/record_equality_struct.csxx"),
        "True\n2\nTrue\n9\nTrue\n10\nTrue\n",
    );
}

#[test]
fn nested_records_keep_temporaries_alive_and_propagate_exceptions() {
    let collections = run_both(
        r#"using System;
using System.Collections.Generic;

var owner = new Key(42, "first-" + 1);
var copy = new Key(42, "second-" + 2);
var a = new Envelope(2, new Entry(owner), null);
var b = new Envelope(2, new Entry(copy), null);
Console.WriteLine(a == b && a.Equals(b) && a.GetHashCode() == b.GetHashCode());
Console.WriteLine(a.Value.Equals(b.Value));
var map = new Dictionary<Envelope, string>();
map.Add(a, "value-" + 3);
Console.WriteLine(map[b]);
Console.WriteLine(owner.Label);
Console.WriteLine(copy.Label);
Console.WriteLine(a != new Envelope(1, new Entry(new Key(-1, "fail")), null));
try { Console.WriteLine(a == new Envelope(2, new Entry(new Key(-1, "fail")), null)); }
catch (InvalidOperationException e) { Console.WriteLine(e.Message); }
try { map.Add(new Envelope(2, new Entry(new Key(-1, "bad")), null), "missing"); }
catch (InvalidOperationException e) { Console.WriteLine(e.Message); }
Console.WriteLine(map.Count);
Console.WriteLine(map[b]);
var value = new Entry(owner);
Console.WriteLine(value.Equals(Replace.Change(ref value)));
Console.WriteLine(value.Key.Id);
var keys = new[] { owner };
var x = new Batch(keys, owner);
var y = new Batch(keys, copy);
Console.WriteLine(x == y && x.GetHashCode() == y.GetHashCode());
Console.WriteLine(x != new Batch(new[] { owner }, owner));
Console.WriteLine(new Ordinary().Equals());

record Envelope(int Sequence, Entry Value, Key? Fallback);
record struct Entry(Key Key);
record Batch(Key[] Items, Key Main);

class Ordinary
{
    public int Equals() => 17;
    public bool Equals(int code) => code == 17;
}

static class Replace
{
    public static Entry Change(ref Entry value)
    {
        value = new Entry(new Key(9, "new"));
        return new Entry(new Key(9, "old"));
    }
}

sealed record Key(int Id, string Label)
{
    private string Allocate()
    {
        string s = "";
        for (int i = 0; i < 20; i++) s = "temp-" + i;
        return s;
    }
    public bool Equals(Key? other)
    {
        if (other == null) return false;
        var text = Allocate();
        if (other.Id < 0) throw new InvalidOperationException("equal " + text);
        return Id == other.Id && Label.Length > 0 && other.Label.Length > 0;
    }
    public override int GetHashCode()
    {
        var text = Allocate();
        if (Id < 0) throw new InvalidOperationException("hash " + text);
        return Id;
    }
}
"#,
        "True\nTrue\nvalue-3\nfirst-1\nsecond-2\nTrue\nequal temp-19\nhash temp-19\n1\nvalue-3\nTrue\n9\nTrue\nTrue\n17\n",
    );
    assert!(collections > 50, "only {collections} collections");
}

#[test]
fn struct_operators_copy_receivers_and_direct_calls_use_the_original() {
    run_both(
        r#"using System;

var left = new Product(3, 0);
var right = new Product(3, 5);
Console.WriteLine(left == right);
Console.WriteLine(left.Calls);
Console.WriteLine(left.Equals(right));
Console.WriteLine(left.Calls);
var a = new Box(left);
var b = new Box(right);
Console.WriteLine(a.Equals(b) && a.GetHashCode() == b.GetHashCode());
Console.WriteLine(a.Item.Calls);
Console.WriteLine(left.GetHashCode());
Console.WriteLine(left.Calls);

record Box(Product Item);

record struct Product(int Id, int Calls)
{
    public bool Equals(Product other) { Calls++; return Id == other.Id; }
    public override int GetHashCode() { Calls++; return Id; }
}
"#,
        "True\n0\nTrue\n1\nTrue\n1\n3\n2\n",
    );
}

#[test]
fn invalid_signatures_and_unpaired_methods_have_specific_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    for (source, diagnostic) in [
        (
            include_str!("compatibility/reject/record_equality_virtual.csxx"),
            "public virtual bool Equals",
        ),
        (
            "return; sealed record R(int X) { public virtual bool Equals(R r) => true; }",
            "public bool Equals",
        ),
        (
            "return; record struct R(int X) { public static bool Equals(R r) => true; }",
            "public bool Equals",
        ),
        (
            "return; record struct R<T>(T X) { public bool Equals(R<int> r) => true; }",
            "public bool Equals",
        ),
        (
            "return; record struct R(int X) { public bool Equals(R r) => true; public bool Equals(int n) => false; public override int GetHashCode() => 1; }",
            "public bool Equals",
        ),
        (
            "return; record struct R(int X) { public bool Equals(R r) => true; }",
            "must define Equals and GetHashCode together",
        ),
        (
            "return; record R(int X) { public override int GetHashCode() => 4; }",
            "must define Equals and GetHashCode together",
        ),
        (
            "return; record R(int X) { public override bool GetHashCode() => false; }",
            "public override int GetHashCode",
        ),
    ] {
        fs::write(dir.path().join("Program.csxx"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Program.csxx"])
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(1), "{source}: {result:?}");
        assert!(
            errors.contains("CSXX2002") && errors.contains(diagnostic),
            "{source}: {errors}"
        );
    }
}

#[test]
fn class_identity_and_null_tests_are_distinct_from_typed_equality() {
    // Deliberately non-reflexive to observe exactly which operations call
    // Equals. Patterns, conditional access and generic identity bypass it.
    run_both(
        r#"using System;
using System.Collections.Generic;

var a = new Key(1);
var alias = a;
Console.WriteLine(a == null);
Console.WriteLine(a == alias);
Console.WriteLine(a?.N ?? 0);
Console.WriteLine(a is null);
Console.WriteLine(Check.Missing(a));
var list = new List<Key> { a };
Console.WriteLine(list.Contains(a));
Console.WriteLine(list.Contains(null));
Console.WriteLine(a != null);
Console.WriteLine(a.Equals(null));

record Key(int N)
{
    public virtual bool Equals(Key? other)
    {
        Console.WriteLine(other is null ? "null" : "hit");
        return other is null;
    }
    public override int GetHashCode() => N;
}

static class Check
{
    public static bool Missing<T>(T value) where T : class => value == null;
}
"#,
        "null\nTrue\nTrue\n1\nFalse\nFalse\nhit\nFalse\nFalse\nnull\nFalse\nnull\nTrue\n",
    );
}

#[test]
fn symbol_index_exposes_only_the_declared_equality_pair_and_constructor_overloads() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Types.csxx"),
        r#"record struct Item<T>(int Id, T Value)
{
    public Item(T value) : this(7, value) { }
    public bool Equals(Item<T> key) => Id == key.Id;
    public override int GetHashCode() => Id;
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
    assert!(!String::from_utf8_lossy(&result.stdout).contains("#members"));
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&result.stdout).unwrap();
    let members = |name: &str| {
        rows.iter()
            .filter(|row| row["name"] == name && row["owner"] == "Item")
            .collect::<Vec<_>>()
    };
    assert_eq!(members("Equals").len(), 1);
    assert_eq!(members("Equals")[0]["params"][0]["name"], "key");
    assert_eq!(members("GetHashCode").len(), 1);
    let mut arities: Vec<_> = members("Item")
        .iter()
        .map(|row| row["params"].as_array().unwrap().len())
        .collect();
    arities.sort_unstable();
    assert_eq!(arities, [0, 1, 2]);
}

#[test]
fn partial_body_cache_rebuilds_call_indices_before_emitting_ir() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Program.csxx");
    // Keep the generic declaration graph unchanged. Generic bodies are
    // themselves specialization dependencies and invalidate the full graph.
    let source = r#"using System;
var key = new Key(5);
Console.WriteLine(key == new Key(5));
Console.WriteLine(key.GetHashCode());
sealed record Key(int Id)
{
    public bool Equals(Key? other) => other is not null && Id == other.Id;
    public override int GetHashCode() => Id % 10;
}
"#;
    let emit = |flags: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["emit-ir", "Program.csxx"])
            .args(flags)
            .env_remove("CSXX_NO_CACHE")
            .env("CSXX_CACHE_DIR", dir.path().join("cache"))
            .env("CSXX_BUILD_TRACE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output
    };
    fs::write(&file, source).unwrap();
    let original = emit(&[]);
    fs::write(&file, source.replace("Id % 10", "Id % 11")).unwrap();
    let edited = emit(&[]);
    let log = String::from_utf8_lossy(&edited.stderr);
    assert!(
        log.lines()
            .any(|line| line.contains("\"bodies\"") && line.contains("\"partial\"")),
        "{log}"
    );
    assert!(original.stdout != edited.stdout);
    assert!(edited.stdout == emit(&["--no-cache"]).stdout);
}
