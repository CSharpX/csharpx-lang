//! Keep collections, collection elements and indexer operands alive across
//! forced collections, then check that unused backing slots release references.
use std::{collections::HashMap, fs, process::Command};

fn run(source: &str, release: bool, expected: &str) -> HashMap<String, usize> {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Collections.csxx"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["run", "Collections.csxx"])
        .args(release.then_some("--release"))
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_GC_STATS", "1")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        expected,
        "{output:?}"
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    stderr
        .lines()
        .find_map(|line| line.strip_prefix("CSharpX GC: "))
        .unwrap_or_else(|| panic!("no GC statistics: {stderr}"))
        .split_whitespace()
        .map(|entry| {
            let (key, value) = entry.split_once('=').unwrap();
            (key.to_owned(), value.parse().unwrap())
        })
        .collect()
}

const DETACH: &str = r#"using System;
using System.Collections.Generic;

var owner = new Holder {
    Words = new List<string> { Probe.Text(1), Probe.Text(2) },
    Names = new Dictionary<string, string> {
        { "key1", Probe.Text(3) }, { "key2", Probe.Text(4) },
        { "key3", Probe.Text(5) }, { "key4", Probe.Text(6) },
        { "key5", Probe.Text(7) }
    }
};
Console.WriteLine(owner.Names["key5"]);
string updated = Probe.Choose(owner)[Probe.Key()] += Probe.Detach(owner);
Console.WriteLine(updated);
Console.WriteLine(owner.Words[0] += Probe.Drop(owner));

class Holder {
    public List<string> Words;
    public Dictionary<string, string> Names;
}
static class Probe {
    public static string Text(int n) {
        for (int i = 0; i < 4; i++) {
            var temp = new int[16];
        }
        return "value" + n;
    }
    public static Dictionary<string, string> Choose(Holder owner) {
        Console.Write("receiver ");
        return owner.Names;
    }
    public static string Key() {
        Console.Write("key ");
        return "key" + 1;
    }
    public static string Detach(Holder owner) {
        Console.Write("rhs ");
        owner.Names.Clear();
        owner.Names = null;
        return Text(9);
    }
    public static string Drop(Holder owner) {
        owner.Words[0] = null;
        owner.Words = null;
        return Text(8);
    }
}
"#;

#[test]
fn initializer_and_indexer_temporaries_survive_detached_receivers() {
    for release in [false, true] {
        let stats = run(
            DETACH,
            release,
            "value7\nreceiver key rhs value3value9\nvalue1value8\n",
        );
        assert!(stats["collections"] >= 36, "{stats:?}");
    }
}

const KEYS: &str = r#"using System;
using System.Collections.Generic;

var values = new Dictionary<Token, string>();
var keys = new List<Token>();
for (int i = 0; i < 64; i++) {
    var token = new Token {
        Data = new Detail { Text = "item\0" + i, Owner = new Owner(), Buffer = new int[1] },
        Number = double.Parse("NaN"), Scale = -0.0f, Id = 5000000000L + i
    };
    values[token] = "value" + i;
    keys.Add(token);
}
var query = keys[8];
query.Data.Text = "item\08";
query.Number = -double.Parse("NaN");
query.Scale = 0f;
query.Data.Owner.Value++;
query.Data.Buffer[0]++;
Console.WriteLine(values[query]);
Console.WriteLine(keys.Contains(query));
query.Data.Owner = new Owner();
Console.WriteLine(values.ContainsKey(query));
query = keys[8];
query.Data.Buffer = new int[1];
Console.WriteLine(keys.Contains(query));

struct Token {
    public Detail Data;
    public double Number;
    public float Scale;
    public long Id;
    public string Optional;
}
struct Detail { public string Text; public Owner Owner; public int[] Buffer; }
class Owner { public int Value; }
"#;

#[test]
fn resized_tables_keep_nested_struct_keys_and_stable_reference_hashes() {
    for release in [false, true] {
        let stats = run(KEYS, release, "value8\nTrue\nFalse\nFalse\n");
        assert!(stats["collections"] >= 64, "{stats:?}");
    }
}

const RELEASE: &str = r#"using System;
using System.Collections.Generic;
var list = new List<Block>();
var map = new Dictionary<int, Block>();
for (int i = 0; i < 64; i++) {
    list.Add(new Block { Data = new int[4096] });
    map.Add(i, new Block { Data = new int[4096] });
}
list.Clear();
for (int i = 0; i < 64; i++) map.Remove(i);
for (int i = 0; i < 2; i++) {
    var temp = new int[1];
}
Console.WriteLine(list.Count + map.Count);
class Block { public int[] Data; }
"#;

#[test]
fn cleared_and_removed_slots_do_not_keep_payloads_alive() {
    for release in [false, true] {
        let stats = run(RELEASE, release, "0\n");
        assert!(stats["peak_bytes"] >= 2 * 1024 * 1024, "{stats:?}");
        assert!(stats["heap_bytes"] < 64 * 1024, "{stats:?}");
    }
}
