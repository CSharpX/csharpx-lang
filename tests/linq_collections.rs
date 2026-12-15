//! Collection projections exercise native iterators, selectors and dictionary keys.
use std::{fs, process::Command};

fn profiles(program: &str, lines: &[&str]) {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("Program.csxx"), program).unwrap();
    for release in [false, true] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(directory.path())
            .args(["run", "Program.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout.lines().collect::<Vec<_>>(), lines);
    }
}

#[test]
fn flat_projection_defers_each_selector_and_restarts_both_cursors() {
    profiles(
        r#"using System;
using System.Linq;
using System.Collections.Generic;
int[] rows = { 0, 2, 3 };
int calls = 0;
var values = rows.SelectMany(x => { calls++; return Enumerable.Range(1, x); });
Console.WriteLine(calls);
Console.WriteLine(values.Take(1).Sum());
Console.WriteLine(calls);
Console.WriteLine(values.Sum());
Console.WriteLine(calls);
Console.WriteLine(values.Count());
Console.WriteLine(calls);
Console.WriteLine(rows.SelectMany<int, int>(x => new int[] { x, x * 2 }).Sum());
Console.WriteLine(Enumerable.SelectMany(rows, x => new List<int>() { x, x }).Sum());
Func<int, string[]> words = n => new string[] { "row" + n };
foreach (var word in rows.SelectMany(words)) Console.WriteLine(word);
var empty = Enumerable.Empty<int>().SelectMany(x => new int[] { x });
Console.WriteLine(empty.Count());
"#,
        &[
            "0", "1", "2", "9", "5", "5", "8", "15", "10", "row0", "row2", "row3", "0",
        ],
    );
}

#[test]
fn dictionary_selectors_run_once_in_order_and_duplicate_keys_are_catchable() {
    profiles(
        r#"using System;
using System.Linq;
using System.Collections.Generic;
string[] names = { "a", "bb", "ccc" };
var lengths = names.ToDictionary(name => name.Length);
Console.WriteLine(lengths[2]);
string order = "";
var indexed = Enumerable.ToDictionary<string, string, int>(names,
    name => { order += "K"; return name; },
    name => { order += "V"; return name.Length; });
Console.WriteLine(order);
Console.WriteLine(indexed["ccc"]);
Console.WriteLine(Enumerable.Empty<int>().ToDictionary(n => n).Count);
Console.WriteLine(Enumerable.Range(0, 12).ToDictionary(i => i, i => i * i)[11]);
try { var duplicate = names.ToDictionary(x => "key"); }
catch (InvalidOperationException) { Console.WriteLine("duplicate"); }
try { var duplicate = names.ToDictionary(x => 0, x => x); }
catch (InvalidOperationException) { Console.WriteLine("duplicate value"); }
string[] bad = { null };
try { var table = bad.ToDictionary(s => s); }
catch (InvalidOperationException) { Console.WriteLine("null key"); }
var nullable = bad.ToDictionary(s => 1, s => s);
Console.WriteLine(nullable[1] == null);
"#,
        &[
            "bb",
            "KVKVKV",
            "3",
            "0",
            "121",
            "duplicate",
            "duplicate value",
            "null key",
            "True",
        ],
    );
}

#[test]
fn nulls_are_checked_at_the_correct_evaluation_point() {
    profiles(
        r#"using System;
using System.Linq;
using System.Collections.Generic;
IEnumerable<int> source = null;
Func<int, int[]> arrays = null;
Func<int, int> missing = null;
var empty = Enumerable.Empty<int>();
try { var q = source.SelectMany(n => new int[0]); }
catch (InvalidOperationException) { Console.WriteLine("source"); }
try { var q = empty.SelectMany(arrays); }
catch (InvalidOperationException) { Console.WriteLine("selector"); }
try { var map = empty.ToDictionary(missing); }
catch (InvalidOperationException) { Console.WriteLine("key"); }
try { var map = empty.ToDictionary(n => n, missing); }
catch (InvalidOperationException) { Console.WriteLine("value"); }
int[] none = null;
var lazy = Enumerable.Range(0, 2).SelectMany(n => n == 0 ? new int[] { 42 } : none);
Console.WriteLine(lazy.First());
try { Console.WriteLine(lazy.Count()); }
catch (InvalidOperationException) { Console.WriteLine("inner"); }
"#,
        &["source", "selector", "key", "value", "42", "inner"],
    );
}

#[test]
fn unsupported_overloads_and_invalid_projections_have_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    for call in [
        "SelectMany()",
        "SelectMany(x => x)",
        "SelectMany(x => new int[0], (x,y) => y)",
        "SelectMany<int, string>(n => new int[0])",
        "SelectMany((x,i) => new int[0])",
        "ToDictionary()",
        "ToDictionary(n => n, n => n, n => n)",
        "ToDictionary<int>(n => n)",
    ] {
        fs::write(
            dir.path().join("Program.csxx"),
            format!("using System.Linq;\nvar result = Enumerable.Range(0,1).{call};"),
        )
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Program.csxx"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success()
                && (err.contains("CSXX2026") || err.contains("CSXX2025"))
                && !err.contains("panicked"),
            "{call}: {err}"
        );
    }
}
