//! Numerical and argument semantics for the native LINQ implementation.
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
fn sum_and_average_preserve_precision_and_signal_overflow() {
    profiles(
        r#"using System;
using System.Linq;

float[] samples = { 16777216f, 1f, -16777216f };
float sum = samples.Sum();
float average = samples.Average();
Console.WriteLine(sum == 1f);
Console.WriteLine(average == 1f / 3f);
Console.WriteLine(samples.Sum(x => x) == 1f);
Console.WriteLine(samples.Average(x => x) == 1f / 3f);
double precise = 16777217.0;
Console.WriteLine((float)precise == 16777216f);
Console.WriteLine((double)(float)precise != precise);
Console.WriteLine(Enumerable.Empty<float>().Sum() == 0f);
long[] wide = { 9007199254740993L, -9007199254740992L };
Console.WriteLine(wide.Average() == 0.5);
int[] pair = { 2147483647, 2147483646 };
Console.WriteLine(pair.Average() == 2147483646.5);
long[] high = { 9223372036854775807L, 1L };
long[] low = { -9223372036854775808L, -1L };
try { Console.WriteLine(high.Average()); }
catch (InvalidOperationException) { Console.WriteLine("positive overflow"); }
try { Console.WriteLine(low.Average()); }
catch (InvalidOperationException) { Console.WriteLine("negative overflow"); }
try { Console.WriteLine(high.Sum()); }
catch (InvalidOperationException) { Console.WriteLine("sum overflow"); }
try { Console.WriteLine(Enumerable.Empty<double>().Average()); }
catch (InvalidOperationException) { Console.WriteLine("empty average"); }
"#,
        &[
            "True",
            "True",
            "True",
            "True",
            "True",
            "True",
            "True",
            "True",
            "True",
            "positive overflow",
            "negative overflow",
            "sum overflow",
            "empty average",
        ],
    );
}

#[test]
fn string_extremes_skip_nulls_and_return_null_on_empty() {
    profiles(
        r#"using System;
using System.Linq;
string[] values = { null, "z", "a", null, "m" };
Console.WriteLine(values.Min());
Console.WriteLine(values.Max());
Console.WriteLine(values.Min(s => s));
Console.WriteLine(values.Max(s => s));
Console.WriteLine(values.Where(s => s == null).Min() == null);
Console.WriteLine(values.Take(0).Max() == null);
Console.WriteLine(Enumerable.Empty<string>().Min() == null);
Console.WriteLine(Enumerable.Repeat<string>(null, 2).Max() == null);
try { Console.WriteLine(Enumerable.Empty<int>().Min()); }
catch (InvalidOperationException) { Console.WriteLine("empty numeric"); }
"#,
        &[
            "a",
            "z",
            "a",
            "z",
            "True",
            "True",
            "True",
            "True",
            "empty numeric",
        ],
    );
}

#[test]
fn reject_null_arguments_before_enumeration_and_leave_valid_pipelines_lazy() {
    profiles(
        r#"using System;
using System.Collections.Generic;
using System.Linq;
int[] vector = null;
List<int> list = null;
IEnumerable<int> sequence = null;
Func<int, bool> test = null;
Func<int, int> selector = null;
Func<int, int, int> fold = null;
var empty = Enumerable.Empty<int>();
try { var query = vector.Where(i => i > 0); }
catch (InvalidOperationException) { Console.WriteLine("vector"); }
try { var query = list.Take(0); }
catch (InvalidOperationException) { Console.WriteLine("list"); }
try { var query = sequence.Select(n => n); }
catch (InvalidOperationException) { Console.WriteLine("sequence"); }
try { var query = empty.Concat(sequence); }
catch (InvalidOperationException) { Console.WriteLine("second"); }
try { Console.WriteLine(sequence.Sum()); }
catch (InvalidOperationException) { Console.WriteLine("sum"); }
try { var query = empty.Where(test); }
catch (InvalidOperationException) { Console.WriteLine("where"); }
try { Console.WriteLine(empty.All(test)); }
catch (InvalidOperationException) { Console.WriteLine("all"); }
try { var query = empty.Select(selector); }
catch (InvalidOperationException) { Console.WriteLine("select"); }
try { var query = empty.OrderBy(selector); }
catch (InvalidOperationException) { Console.WriteLine("order"); }
try { Console.WriteLine(empty.Aggregate(5, fold)); }
catch (InvalidOperationException) { Console.WriteLine("aggregate"); }
int calls = 0;
var valid = Enumerable.Range(1, 5).Select(i => ++calls).Take(1);
Console.WriteLine(calls);
Console.WriteLine(valid.First());
Console.WriteLine(calls);
"#,
        &[
            "vector",
            "list",
            "sequence",
            "second",
            "sum",
            "where",
            "all",
            "select",
            "order",
            "aggregate",
            "0",
            "1",
            "1",
        ],
    );
}

#[test]
fn sequence_conversions_preserve_null_and_each_operator_guards_its_source() {
    use std::fmt::Write;

    let mut program = String::from(
        r#"using System;
using System.Collections.Generic;
using System.Linq;
int[] vector = null;
List<int> list = null;
IEnumerable<int> fromArray = vector;
IEnumerable<int> fromList = list;
Console.WriteLine(fromArray == null);
Console.WriteLine(fromList == null);
Console.WriteLine(vector.AsEnumerable() == null);
Console.WriteLine(list.AsEnumerable() == null);
int calls = 0;
try { var q = vector.Take(++calls); }
catch (InvalidOperationException) { Console.WriteLine(calls); }
IEnumerable<int> source = null;
"#,
    );
    let mut lines = vec!["True", "True", "True", "True", "1"];
    for call in [
        "Where(n => n > 0)",
        "Select(n => n)",
        "Take(0)",
        "Skip(1)",
        "Distinct()",
        "Reverse()",
        "OrderBy(n => n)",
        "OrderByDescending(n => n)",
        "Concat(new int[0])",
        "Any()",
        "All(n => n > 0)",
        "Count()",
        "Contains(1)",
        "Sum()",
        "Average()",
        "Min()",
        "Max()",
        "ToArray()",
        "ToList()",
        "First()",
        "FirstOrDefault()",
        "Last()",
        "LastOrDefault()",
        "Single()",
        "SingleOrDefault()",
        "Aggregate((a, b) => a+b)",
        "Aggregate(0, (a, b) => a+b)",
    ] {
        writeln!(
            program,
            r#"try {{ var result = source.{call}; }}
catch (InvalidOperationException) {{ Console.WriteLine("{call}"); }}"#
        )
        .unwrap();
        lines.push(call);
    }
    profiles(&program, &lines);
}
