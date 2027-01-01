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
fn overload_resolution_keeps_named_sequences_on_the_outer_call() {
    profiles(
        r#"using System;
using System.Collections.Generic;
using System.Linq;
var list = new List<int> { 4, 5 };
int[] array = { 1, 2, 3 };
var set = new HashSet<int> { 6, 7 };
var queue = new Queue<int>();
queue.Enqueue(8);
var stack = new Stack<int>();
stack.Push(9);
Probe.Print(items: list);
Probe.Print(items: array);
Probe.Print(items: set);
Probe.Print(items: queue);
Probe.Print(items: stack);
Probe.Print(items: new int[] { 13 }, prefix: Probe.Prefix());
Probe.Print(items: new List<int> { 24, 25 }, prefix: "+");
static class Probe {
    public static void Print(IEnumerable<string> items, string prefix = "=") { Console.WriteLine("oops"); }
    public static string Prefix() { Console.WriteLine("once"); return "!"; }
    public static void Print(IEnumerable<int> items, string prefix = "=") {
        Console.WriteLine(prefix + items.Sum());
    }
}"#,
        &["=9", "=6", "=13", "=8", "=9", "once", "!13", "+49"],
    );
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
fn left_join_zip_tails_and_terminal_overloads() {
    profiles(
        r#"using System;
using System.Linq;

int[] ids = [2, 1, 4];
string[] names = ["a", "ab", "", "b", "cd"];
var joined = from id in ids
             join name in names on id equals name.Length into matches
             from name in matches.DefaultIfEmpty("?")
             select id + ":" + name;
Console.WriteLine(string.Join(",", joined.ToArray()));
var left = ids.LeftJoin(names, id => id, name => name.Length,
    (id, name) => id + ":" + (name == null ? "?" : name));
Console.WriteLine(left.SequenceEqual(joined));
var right = ids.RightJoin(names, id => id, name => name.Length, (id, name) => id + ":" + name);
Console.WriteLine(string.Join(",", right.ToArray()));
Console.WriteLine(ids.LeftJoin(Enumerable.Empty<int>(), x => x, y => y, (x, y) => x + y).SequenceEqual(ids));
var pairs = Enumerable.Zip(ids, names.Take(2), (id, label) => id + ":" + label);
Console.WriteLine(string.Join(",", pairs.ToArray()));
var empty = Enumerable.Empty<int>();
Console.WriteLine(empty.DefaultIfEmpty().Single());
Console.WriteLine(ids.Prepend(0).Append(5).SkipLast(1).TakeLast(3).SequenceEqual(ids));
Console.WriteLine(ids.TakeLast(2147483647).SequenceEqual(ids));
Console.WriteLine(ids.SkipLast(-1).SequenceEqual(ids));
Console.WriteLine(ids.TakeLast(0).Count());
Console.WriteLine(ids.OrderDescending().First());
Console.WriteLine(ids.Order().Last());
Console.WriteLine(ids.MinBy(n=>-n));
Console.WriteLine(ids.MaxBy(n=>-n));
Console.WriteLine(names.MinBy(n=>n.Length)=="");
Console.WriteLine(Enumerable.Empty<string>().MaxBy(x=>x)==null);
Console.WriteLine(names.Aggregate(0, (sum, name) => sum + name.Length, sum => sum+"!"));
Console.WriteLine(ids.LongCount(x=>x>1));
Console.WriteLine(ids.FirstOrDefault(n=>n>5, -1));
Console.WriteLine(ids.LastOrDefault(n=>n>1, -1));
Console.WriteLine(empty.SingleOrDefault(-1));
Console.WriteLine(ids.ElementAt(2));
Console.WriteLine(ids.ElementAtOrDefault(-4));
try { Console.WriteLine(ids.ElementAt(9)); }
catch (InvalidOperationException) { Console.WriteLine("missing"); }
"#,
        &[
            "2:ab,2:cd,1:a,1:b,4:?",
            "True",
            "1:a,2:ab,0:,1:b,2:cd",
            "True",
            "2:a,1:ab",
            "0",
            "True",
            "True",
            "True",
            "0",
            "4",
            "4",
            "4",
            "1",
            "True",
            "True",
            "6!",
            "2",
            "-1",
            "4",
            "-1",
            "4",
            "0",
            "missing",
        ],
    );
}

#[test]
fn hash_operators_keep_order_nulls_and_reusable_cursors() {
    profiles(
        r#"using System;
using System.Linq;
using System.Collections.Generic;
string[] words = [null, "c", "a", null, "b", "c"];
var distinct = words.Distinct();
var first = distinct.GetEnumerator();
Console.WriteLine(first.MoveNext() && first.Current() == null);
Console.WriteLine(string.Join(",", distinct.ToArray()));
Console.WriteLine(first.MoveNext() && first.Current() == "c");
string[] other = [null, "a", "a"];
Console.WriteLine(words.Intersect(other).SequenceEqual(other.Take(2)));
Console.WriteLine(words.Except(other).SequenceEqual(new string[] { "c", "b" }));
Console.WriteLine(words.Union(other).SequenceEqual(distinct));
var grouped = words.GroupBy(w => w, (key, g) => g.Count());
Console.WriteLine(grouped.SequenceEqual(new int[] { 2, 2, 1, 1 }));
var lengths = words.GroupBy(w => w == null, w => w == null ? 0 : w.Length, (k, g) => g.Sum());
Console.WriteLine(lengths.Sum());
int calls = 0;
var inner = words.Select(w => { calls++; return w; });
var joined = words.Join(inner, w => w, w => w, (a, b) => a);
Console.WriteLine(joined.Take(0).Count());
Console.WriteLine(words.Take(0).Join(inner, w => w, w => w, (a, b) => a).Count());
Console.WriteLine(calls);
Console.WriteLine(joined.First());
Console.WriteLine(calls);
Console.WriteLine(joined.Count());
Console.WriteLine(calls);
var saved = words.GroupJoin(words, a => a, b => b, (a, matches) => matches).ToArray();
Console.WriteLine(saved[0].Count());
Console.WriteLine(saved[1].Count());
"#,
        &[
            "True", ",c,a,b", "True", "True", "True", "True", "True", "4", "0", "0", "0", "c", "6",
            "6", "12", "0", "2",
        ],
    );
}

#[test]
fn multi_key_orders_are_stable_and_recompute_each_level_once() {
    profiles(
        r#"using System;
using System.Linq;
int[] numbers = [21, 11, 22, 12, 13];
string trace = "";
IOrderedEnumerable<int> sorted = numbers.OrderBy(x => { trace += "a"; return x / 10; });
var descending = sorted.ThenByDescending(x => { trace += "b"; return x % 2; });
var ascending = sorted.ThenBy(x => x % 2).ThenByDescending(x => x);
Console.WriteLine(trace.Length);
Console.WriteLine(descending.SequenceEqual(new int[] { 11, 13, 12, 21, 22 }));
Console.WriteLine(trace);
Console.WriteLine(ascending.SequenceEqual(new int[] { 12, 13, 11, 22, 21 }));
Console.WriteLine(sorted.SequenceEqual(new int[] { 11, 12, 13, 21, 22 }));
numbers[0] = 10;
Console.WriteLine(descending.SequenceEqual(new int[] { 11, 13, 10, 12, 22 }));
Console.WriteLine(trace.Length);
int calls = 0;
var pipeline = numbers.SkipWhile((n, i) => ++calls < 2).TakeWhile((n, i) => i < 2);
Console.WriteLine(pipeline.Sum());
Console.WriteLine(calls);
Console.WriteLine(numbers.SelectMany((x, i) => new int[] { i }, (x, i) => i).Sum());
"#,
        &[
            "0",
            "True",
            "aaaaabbbbb",
            "True",
            "True",
            "True",
            "30",
            "33",
            "2",
            "10",
        ],
    );
}

#[test]
fn nested_projections_and_covariant_enumeration() {
    profiles(
        r#"using System;
using System.Collections.Generic;
using System.Linq;
int[] data = [5, 4, 1, 3, 2, 7];
var groups = data.GroupBy(x => x % 2);
var flat = groups.SelectMany(g => g);
Console.WriteLine(flat.SequenceEqual(new int[] { 5, 1, 3, 7, 4, 2 }));
var sorted = groups.SelectMany(g => g.Order());
Console.WriteLine(sorted.SequenceEqual(new int[] { 1, 3, 5, 7, 2, 4 }));
var query = from x in data group x by x % 2 into g
            from n in g orderby n ascending select n;
Console.WriteLine(query.SequenceEqual(Enumerable.Range(1, 5).Append(7)));
IEnumerable<Dog> dogs = new Dog[] { new Dog(), new Dog() };
IEnumerable<Animal> animals = dogs;
Console.WriteLine(animals.First().Speak());
class Animal { public virtual string Speak() => "animal"; }
class Dog : Animal { public override string Speak() => "dog"; }
"#,
        &["True", "True", "True", "dog"],
    );
}

#[test]
fn null_nan_enum_and_boolean_sort_keys() {
    profiles(
        r#"using System;
using System.Linq;
Tone[] values = [Tone.High, Tone.Low, Tone.Mid];
Console.WriteLine(values.Order().First());
string[] names = [null, "b", "a"];
Console.WriteLine(names.Order().First() == null);
Console.WriteLine(names.MinBy(n => n));
Console.WriteLine(names.OrderBy(n => n == null).First());
double zero = 0;
double nan = zero / zero;
double[] nums = [4, nan, 3, 2, nan, 1];
var next = nums.Order().First();
Console.WriteLine(next != next);
Console.WriteLine(nums.OrderDescending().First() == 4);
Console.WriteLine(nums.Distinct().Count());
Console.WriteLine(nums.SequenceEqual(nums));
enum Tone { Low = -1, Mid, High }
"#,
        &["Low", "True", "a", "b", "True", "True", "5", "True"],
    );
}

#[test]
fn lookups_materialize_once_and_chunks_store_only_the_current_batch() {
    profiles(
        r#"using System;
using System.Linq;
string[] names = [null, "a", null, "ab", "a"];
int calls = 0;
ILookup<string, int> table = names.ToLookup(s => s, s => ++calls);
Console.WriteLine(calls);
Console.WriteLine(table.Contains(null));
Console.WriteLine(table.Count);
Console.WriteLine(table[null].Sum());
Console.WriteLine(table["none"].Count());
Console.WriteLine(table["a"].Sum());
foreach (var g in table) Console.WriteLine(g.Count());
Console.WriteLine(table.SelectMany(g => g).Sum());
Console.WriteLine(names.ToLookup(s => s)["a"].First());
var data = Enumerable.Range(1, 7);
var chunks = data.Chunk(3);
foreach (var chunk in chunks) Console.WriteLine(chunk.Sum());
Console.WriteLine(chunks.SelectMany(chunk => chunk).SequenceEqual(data));
Console.WriteLine(data.Chunk(2147483647).Single().Length);
try { var bad = data.Chunk(0); }
catch (InvalidOperationException) { Console.WriteLine("bad size"); }
"#,
        &[
            "5", "True", "3", "4", "0", "7", "2", "2", "1", "15", "a", "6", "15", "7", "True", "7",
            "bad size",
        ],
    );
}

#[test]
fn keyed_folds_defer_and_restart_without_buffering_groups() {
    profiles(
        r#"using System;
using System.Linq;
int[] rows = [2, 1, 4, 3, 2];
int seeds = 0;
int calls = 0;
var sums = rows.AggregateBy(n => n % 2,
    k => { seeds++; return 10L + k; },
    (total, n) => { calls++; return total + n; });
Console.WriteLine(sums.Take(0).Count());
Console.WriteLine(seeds);
Console.WriteLine(calls);
Console.WriteLine(sums.First().Value);
Console.WriteLine(seeds);
Console.WriteLine(calls);
rows[0] = 5;
Console.WriteLine(sums.First().Value);
Console.WriteLine(seeds);
Console.WriteLine(calls);
Console.WriteLine(Enumerable.CountBy<int, int>(rows, n => n % 2).First().Value);
Console.WriteLine(Enumerable.AggregateBy<int, int, int>(rows, n => n % 2, 1, (p, n) => p * n).Last().Value);
Console.WriteLine(Enumerable.Empty<int>().CountBy(n => n).Count());
string[] bad = ["a", null];
var invalid = bad.CountBy(s => s);
try { Console.WriteLine(invalid.Count()); }
catch (InvalidOperationException) { Console.WriteLine("null key"); }
Func<int, int> missing = null;
try { var q = rows.AggregateBy(n => n, missing, (sum, n) => sum + n); }
catch (InvalidOperationException) { Console.WriteLine("null seed"); }
"#,
        &[
            "0",
            "0",
            "0",
            "18",
            "2",
            "5",
            "20",
            "4",
            "10",
            "3",
            "8",
            "0",
            "null key",
            "null seed",
        ],
    );
}

#[test]
fn unsupported_overloads_and_invalid_projections_have_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    for call in [
        "SelectMany()",
        "SelectMany(x => x)",
        "SelectMany(x => new int[0], (x,y,z) => y)",
        "SelectMany<int, string>(n => new int[0])",
        "SelectMany((x,i,j) => new int[0])",
        "ToDictionary()",
        "ToLookup()",
        "CountBy()",
        "CountBy(n => n, n => n)",
        "AggregateBy(n => n, 0)",
        "AggregateBy(n => n, 0, x => x)",
        "Chunk()",
        "RightJoin(new int[0])",
        "ThenBy(n => n)",
        "Join(1, n => n, n => n, (a, b) => a)",
        "GroupJoin(new int[0], n => n, n => true, (a, b) => a)",
        "DistinctBy()",
        "ExceptBy(new int[0])",
        "Intersect(new int[0], n => n)",
        "Zip(new int[0])",
        "OrderBy(x => x).ThenBy()",
        "DefaultIfEmpty(1, 2)",
        "GroupBy(n => n, (k, rows, extra) => k)",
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
                && (err.contains("CSXX2026")
                    || err.contains("CSXX2025")
                    || (call.starts_with("GroupJoin") && err.contains("CSXX2003")))
                && !err.contains("panicked"),
            "{call}: {err}"
        );
    }
}
