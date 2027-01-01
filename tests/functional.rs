//! Exercise the generated closure classes, captured cells and deferred
//! sequences in native executables under collection at every allocation.
use std::{fs, process::Command};

fn run(program: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("App.csxx"), program).unwrap();
    for release in [false, true] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_WORKERS", "1")
            .args(["run", "App.csxx"])
            .args(release.then_some("--release"))
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            String::from_utf8(result.stdout)
                .unwrap()
                .replace("\r\n", "\n"),
            expected
        );
    }
}

#[test]
fn siblings_nesting_and_escaping_cells() {
    run(
        include_str!("compatibility/match/closures.csxx"),
        "2\n9\n6\n10\n12\n22\n42\n",
    );
}

#[test]
fn captured_out_declarations_share_storage_across_callbacks_and_workers() {
    run(
        include_str!("compatibility/match/captured_out.csxx"),
        "1\n5\n19\n24\n24\n1\n21\n2\nretained\n37\n42\n42\n50\n51\n",
    );
}

#[test]
fn for_and_foreach_captures_instance_binding_and_method_groups() {
    run(
        include_str!("compatibility/match/delegates.csxx"),
        "13\nHello\n5\n5\n3\n4\n5\n10\n12\n2\n",
    );
}

#[test]
fn nested_method_groups_use_lexical_owners() {
    run(
        include_str!("compatibility/match/outer_method_group.csxx"),
        "49\n17\nTrue\n25\n102\n24\n35\n46\n83\nnested\n",
    );
}

#[test]
fn immutable_invocation_lists_and_method_identity() {
    run(
        include_str!("compatibility/match/multicast.csxx"),
        "12\n3\nTrue\nTrue\n15\nTrue\nTrue\n8\nTrue\nTrue\n",
    );
}

#[test]
fn multicast_copies_stop_on_exception_and_update_captured_delegate() {
    run(
        r#"
using System;

Action report = null;
Action invoke = () => report();
Action write = delegate() { Console.WriteLine("first"); };
report += write;
report += () => { throw new Exception("failed"); };
report += () => Console.WriteLine("unreachable");
var entries = report.GetInvocationList();
entries[0] = null;
try { invoke(); }
catch (Exception e) { Console.WriteLine(e.Message); }

var value = new Builder<int>().Build<string>(42, "closed");
Console.WriteLine(value());
int x = 10;
Func<int, int> shadow = static x => x + 1;
Console.WriteLine(shadow(x));
int n = 0;
int.TryParse("1", out n);
Func<int> read = () => n;
n = 9;
Console.WriteLine(read());
class Builder<T> {
    public Func<U> Build<U>(T unused, U value) => () => value;
}
"#,
        "first\nfailed\nclosed\n11\n9\n",
    );
}

#[test]
fn suspending_preserves_deferred_queries_and_returned_closures() {
    run(
        include_str!("compatibility/match/async_closures.csxx"),
        "36\n37\n42\n5\n",
    );
    run(
        include_str!("../examples/Analytics/Program.csxx"),
        "All requests: 155 ms\nSlow requests: 100 ms\n",
    );
}

#[test]
fn deferred_queries_sort_stably_and_repeat() {
    run(
        include_str!("compatibility/match/linq.csxx"),
        "0\n30\n1\n40\n30\n20\n140\n13\nhello!,hi!,ok!\n30\n3840\n7\n3\n0\nX\n",
    );
}

#[test]
fn restartable_iterators_short_circuit_and_observe_changes() {
    run(
        r#"
using System;
using System.Collections.Generic;
using System.Linq;

var values = new List<int> { 1, 2 };
int count = 0;
IEnumerable<int> q = values.Where(n => { count++; return n > 0; });
Console.WriteLine(q.Take(0).Any());
Console.WriteLine(count);
values.Add(3);
Console.WriteLine(q.Any(n => n == 2));
Console.WriteLine(count);
Console.WriteLine(q.All(n => n < 2));
Console.WriteLine(count);
int pairs = 0;
foreach (int outer in q) foreach (var inner in q) pairs += outer * inner;
Console.WriteLine(pairs);
Console.WriteLine(q.Skip(1).Reverse().Concat(new int[] { 4, 5 }).Aggregate((a, b) => a * 10 + b));
Console.WriteLine(Enumerable.Select<int, long>(q, x => x).Sum());
Console.WriteLine(q.Select(Operations.Inc).Last());
Console.WriteLine(q.Contains(4));
Console.WriteLine(q.SingleOrDefault(x => x > 3));
try { q.Single(); }
catch (InvalidOperationException) { Console.WriteLine("many"); }
try { q.Where(n => n < 0).First(); }
catch (InvalidOperationException) { Console.WriteLine("empty"); }
Console.WriteLine(string.CompareOrdinal("\U00010000", "\uE000") < 0);
static class Operations { public static int Inc(int n) => n + 1; }
"#,
        "False\n0\nTrue\n2\nFalse\n4\n36\n3245\n6\n4\nFalse\n0\nmany\nempty\nTrue\n",
    );
}

#[test]
fn unsafe_or_ambiguous_conversions_have_source_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    for (src, code) in [
        (
            "using System; class Bad : Func<int> { public int Invoke() => 1; }",
            "CSXX2025",
        ),
        ("delegate int Bad(ref int n);", "CSXX2025"),
        (
            include_str!("compatibility/reject/outer_instance_group.csxx"),
            "CSXX2017",
        ),
        (
            include_str!("compatibility/reject/static_capture.csxx"),
            "CSXX2025",
        ),
        (
            include_str!("compatibility/reject/lambda_arity.csxx"),
            "CSXX2025",
        ),
        (
            include_str!("compatibility/reject/nested_output.csxx"),
            "CSXX2014",
        ),
        (
            include_str!("compatibility/reject/wrong_source.csxx"),
            "CSXX2026",
        ),
        (
            "using System; Func<int, int> f = (string n) => 1;",
            "CSXX2025",
        ),
        (
            "using System; Action f = C.Get; class C { public static int Get()=>42; }",
            "CSXX2025",
        ),
        (
            r#"using System; int.TryParse("1", out int n); Func<int> f=static () => n;"#,
            "CSXX2025",
        ),
        (
            "using System; class C { public static Func<int> Escape(out int n) { n=1; return () => n; } }",
            "CSXX2025",
        ),
        (
            r#"using System; bool b=false; bool ok=b && int.TryParse("1",out int n); Func<int> f=()=>n;"#,
            "CSXX2021",
        ),
        (
            r#"using System; int.TryParse("1",out long n); Func<long> f=()=>n;"#,
            "CSXX2021",
        ),
        (
            "using System; class C { public static Func<int> Escape(ref int n) => () => n; }",
            "CSXX2025",
        ),
        (
            "using System.Linq; int[] values=[2]; var q=values.Where<string>(n=>n>0);",
            "CSXX2026",
        ),
        (
            "using System.Linq; int[] values=[2]; var q=Enumerable.Select<int>(values, x=>x);",
            "CSXX2026",
        ),
        (
            "int[] data=[1]; var q = from x in data select x;",
            "CSXX2026",
        ),
        (
            "using System; foreach(var x in new int[] {1}) { Action f=()=>x++; }",
            "CSXX2010",
        ),
    ] {
        fs::write(dir.path().join("Bad.csxx"), src).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && log.contains(code) && log.contains("Bad.csxx:"),
            "{src}\n{output:?}"
        );
    }
}

#[test]
fn queries_and_method_chains_preserve_group_order_and_key_identity() {
    run(
        include_str!("compatibility/match/grouping.csxx"),
        "0\n1=15\n0=12\n6\n1\n6\n10\n0\n4\n8\n6\n12\n3\n15\n8\nduplicate\n",
    );
}

#[test]
fn arrays_and_lists_supply_element_bounds_before_binding_dependent_lambdas() {
    run(
        include_str!("compatibility/match/sequence_inference.csxx"),
        "12\n5\n1\nabc\n",
    );
}
