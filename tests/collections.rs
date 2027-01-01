//! Collection semantics exercised through the public CLI and native executables.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

fn build(source: &str, release: bool) -> (tempfile::TempDir, Command) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("App.csxx"), source).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["build", "App.csxx"])
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let profile = if release { "Release" } else { "Debug" };
    let command = Command::new(dir.path().join(format!("bin/{profile}/App{EXE_SUFFIX}")));
    (dir, command)
}

#[test]
fn list_interfaces_preserve_mutations_overload_ranking_and_enumeration() {
    run_both(
        include_str!("compatibility/match/list_interfaces.csxx"),
        "8\nTrue\nFalse\nTrue\n19\nTrue\n15\n2\nTrue\n1\n40\n14\n40\n44\n15\n7\n3\n7\n7\ninterface\narray\nlist\ninterface\ninterface\n3\n4\n1\n10\nTrue\nchanged\n8\nTrue\n0\n",
    );
}

#[test]
fn reference_pairs_and_value_tuples_keep_distinct_identity_and_mutability() {
    run_both(
        include_str!("compatibility/match/reference_tuple.csxx"),
        "weights\ndynamic\n6\nTrue\nFalse\n",
    );
}

fn run_both(source: &str, expected: &str) {
    for release in [false, true] {
        let (_dir, mut app) = build(source, release);
        let output = app.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected.as_bytes(), "{output:?}");
    }
}

#[test]
fn list_order_copy_identity_and_enumeration() {
    run_both(
        r#"using System;
using System.Collections.Generic;
var a = new List<int>(1) { 2, 4, 6 };
a.Insert(0, 1);
a.Insert(2, 3);
a.Insert(a.Count, 7);
int index = 1;
Console.WriteLine(a[index++]++);
Console.WriteLine(index);
Console.WriteLine(++a[index]);
Console.WriteLine(a.Remove(4));
Console.WriteLine(a.Remove(10));
Console.WriteLine(a.IndexOf(6));
a.RemoveAt(1);
int[] copy = a.ToArray();
copy[0] = 100;
var alias = a;
foreach (int n in a) {
    a = null;
    if (n == 6) continue;
    Console.WriteLine(n);
}
Console.WriteLine(alias.Count);
alias.Clear();
alias.Add(11);
Console.WriteLine(alias[0]);
var text = new List<string> { null, "x", "y" };
Console.WriteLine(text.Contains(null) && text.Remove(null) && text.IndexOf("x") == 0);
Console.WriteLine(new List<int>().ToArray().Length);
"#,
        "2\n2\n4\nTrue\nFalse\n3\n1\n4\n7\n4\n11\nTrue\n0\n",
    );
}

#[test]
fn collisions_reuse_and_rehash_preserve_all_live_entries() {
    run_both(
        r#"using System;
using System.Collections.Generic;
var map = new Dictionary<int, int>(1) { { 0, 1 }, { 4, 2 }, { 8, 3 }, { 12, 4 } };
Console.WriteLine(map.Remove(8) && map.Remove(0) && !map.Remove(8));
Console.WriteLine(map.TryAdd(16, 5) && !map.TryAdd(16, 9));
map.Add(20, 6);
map[24] = 7;
map[16]++;
Console.WriteLine(map[4] + map[12] + map[16] + map[20] + map[24]);
map.Clear();
for (int i = 0; i < 512; i++) map[i * 64] = i;
for (int i = 0; i < 512; i += 2) map.Remove(i * 64);
for (int i = 0; i < 128; i++) map.Add(-1 - i, i);
int sum = 0;
foreach (KeyValuePair<int, int> pair in map) {
    if (pair.Value != map[pair.Key]) return 1;
    sum += pair.Value;
}
Console.WriteLine(sum);
Console.WriteLine(map.Count);
map.Clear();
Console.WriteLine(map.Count);
var duplicate = new Dictionary<string, int> { ["x"] = 3, ["x"] = 7 };
Console.WriteLine(duplicate.Count + duplicate["x"]);
var pair2 = new KeyValuePair<string, int>("n", 12);
Console.WriteLine(pair2.Key + pair2.Value);
return 0;
"#,
        "True\nTrue\n25\n73664\n384\n0\n8\nn12\n",
    );
}

#[test]
fn generic_contracts_and_nested_collections_dispatch_by_closed_type() {
    run_both(
        r#"using System;
using System.Collections.Generic;
using Models;
var cards = new List<IReader<string>> { new Box<string>("tea"), new Message() };
var table = new Dictionary<string, List<IReader<string>>> { ["drinks"] = cards };
foreach (var entry in table) {
    Console.WriteLine(entry.Key);
    foreach (var reader in entry.Value) Console.WriteLine(reader.Read());
}
IReader<int> n = new Box<int>(42);
Console.WriteLine(n.Read());
var plain = new System.Collections.Generic.List<int> { 2 };
Console.WriteLine(plain[0]);
namespace Models {
    public interface IReader<T> { T Read(); }
    public class Box<T> : IReader<T> {
        T value;
        public Box(T value) => this.value = value;
        public T Read() => value;
    }
    public class Message : Models.IReader<string> { public string Read() => "coffee"; }
}
"#,
        "drinks\ntea\ncoffee\n42\n2\n",
    );
}

#[test]
fn fault_paths_have_specific_runtime_diagnostics() {
    let source = r#"using System.Collections.Generic;
var a = new List<int> { 1, 2 };
var d = new Dictionary<string, int> { ["x"] = 1 };
string mode = args[0];
if (mode == "bounds") a[a.Count] = 3;
if (mode == "negative") a.RemoveAt(-1);
if (mode == "capacity") new List<int>(-1);
if (mode == "size") new Dictionary<int, int>(-1);
if (mode == "missing") d["absent"]++;
if (mode == "duplicate") d.Add("x", 2);
if (mode == "null") d[null] = 1;
if (mode == "list") foreach (var item in a) a[0] = item;
if (mode == "map") foreach (var item in d) d.Remove(item.Key);
"#;
    for release in [false, true] {
        let (dir, app) = build(source, release);
        for (mode, reason) in [
            ("bounds", "list index out of range"),
            ("negative", "list index out of range"),
            ("capacity", "negative list capacity"),
            ("size", "negative dictionary capacity"),
            ("missing", "dictionary key not found"),
            ("duplicate", "duplicate dictionary key"),
            ("null", "null dictionary key"),
            ("list", "list modified during enumeration"),
            ("map", "dictionary modified during enumeration"),
        ] {
            let output = Command::new(app.get_program())
                .current_dir(dir.path())
                .arg(mode)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1), "{mode}: {output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(reason),
                "{mode}: {output:?}"
            );
        }
    }
}

#[test]
fn reject_invalid_access_or_mismatched_contracts_during_check() {
    let dir = tempfile::tempdir().unwrap();
    for (source, code) in [
        ("new List<int>().Count = 3;", "CSXX2017"),
        ("new List<int>().Add(false);", "CSXX2003"),
        ("new List<int>().GetItem(1);", "CSXX2008"),
        ("new List<int> { 1, true };", "CSXX2003"),
        ("new List<int> { { 1, 2 } };", "CSXX2008"),
        ("new Dictionary<int,int> { 1 };", "CSXX2008"),
        (
            "var d = new Dictionary<int, int>(); d[false] = 2;",
            "CSXX2003",
        ),
        (
            "var d = new Dictionary<string, int>(); d[\"x\"] = null;",
            "CSXX2003",
        ),
        (
            "var x = new List<Point>(); x[0].N++; struct Point { public int N; }",
            "CSXX2010",
        ),
        (
            "var p = new KeyValuePair<int,int>(); p.Key = 9;",
            "CSXX2017",
        ),
        ("new KeyValuePair<int,int> { Value = 2 };", "CSXX2017"),
        ("new KeyValuePair<int,int>(1);", "CSXX2008"),
        ("var x = Intrinsic.Hash(3);", "CSXX2008"),
        (
            "I<int> x = new C(); interface I<T> {} class C : I<string> {}",
            "CSXX2003",
        ),
        (
            "return; interface I<T> { T Read(); } class C : I<int> { public long Read() => 0; }",
            "CSXX2018",
        ),
        (
            "return; interface I<T> {} class C<T> : I<T>, I<T> {}",
            "CSXX2018",
        ),
        (
            "return; interface I<T> {} class C : I<int, int> {}",
            "CSXX2014",
        ),
        ("return; interface I<T> {} class C : I {}", "CSXX2014"),
        (
            "new C { 1 }; class C { public void Add(int n) {} }",
            "CSXX2010",
        ),
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!("using System.Collections.Generic; {source}"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(code),
            "{source}: {output:?}"
        );
    }
}
