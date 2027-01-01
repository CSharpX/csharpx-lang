//! Observable behavior of immediate and reusable native LINQ pipelines.
use serde_json::Value;
use std::{fs, process::Command};

fn profiles(program: &str, expected: &str) {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("Program.csxx"), program).unwrap();
    for release in [false, true] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(directory.path())
            .args(["run", "Program.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_GC_STATS", "0")
            .output()
            .unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
            expected
        );
    }
}

macro_rules! shared {
    ($name:ident) => {
        #[test]
        fn $name() {
            let cases: Value =
                serde_json::from_str(include_str!("compatibility/cases.json")).unwrap();
            profiles(
                include_str!(concat!("compatibility/match/", stringify!($name), ".csxx")),
                cases["match"][stringify!($name)]["stdout"]
                    .as_str()
                    .unwrap(),
            );
        }
    };
}

shared!(linq_sum_shapes);
shared!(linq_sum_order);
shared!(linq_sum_overflow);

#[test]
fn inherited_sequence_supports_captured_foreach_and_query_methods() {
    profiles(
        include_str!("compatibility/match/inherited_enumeration.csxx"),
        "15\n14\n83\nFalse\n4\n10\n20\n",
    );
}

#[test]
fn sum_uses_the_projection_width_and_builtin_faults_with_only_the_linq_import() {
    profiles(
        r#"using System.Linq;
int[] data = [2147483647, 1];
long[] wide = [9223372036854775807L, 1L];
if (data.Where(n => n > 0).Select(n => (long)n).Sum() != 2147483648L) return 2;
if (wide.Where(n => n > 0).Select(n => unchecked((int)n)).Sum() != 0) return 3;
try { data.Where(n => n > 0).Select(n => n).Sum(); return 4; }
catch (System.OverflowException) { }
try { wide.Where(n => n > 0).Select(n => n).Sum(); return 1; }
catch (System.OverflowException) { return 0; }
"#,
        "",
    );
}

#[test]
fn list_snapshots_stay_stable_until_reenumeration() {
    // CSharpX copies a list at cursor creation. This is a deliberate
    // difference from .NET's active enumerator version checks.
    profiles(
        r#"using System;
using System.Collections.Generic;
using System.Linq;

var list = new List<int>() { 1, 2, 3 };
var deferred = list.Where(n => n > 0).Select(n => n);
list.Add(4);
Console.WriteLine(deferred.Sum());
Console.WriteLine(list.Where(n => n > 0).Select(n => {
    if (n == 1) { list[1] = 20; list.Add(5); }
    return n;
}).Sum());
Console.WriteLine(deferred.Sum());
"#,
        "10\n10\n33\n",
    );
}

#[test]
fn validate_each_operator_after_its_arguments_and_before_the_next_call() {
    profiles(
        r#"using System;
using System.Linq;

int[] missing = null;
int[] empty = [];
Func<int, bool> badPredicate = null;
Func<int, int> badSelector = null;
try { Console.WriteLine(missing.Where(n => n > 0).Select(n => n * 2).Sum()); }
catch (InvalidOperationException e) { Console.WriteLine(e.Message); }
try { Console.WriteLine(missing.Where(Factory.Test()).Select(Factory.Map()).Sum()); }
catch (InvalidOperationException e) { Console.WriteLine(e.Message); }
try { Console.WriteLine(empty.Where(badPredicate).Select(Factory.Map()).Sum()); }
catch (InvalidOperationException e) { Console.WriteLine(e.Message); }
try { Console.WriteLine(empty.Where(n => true).Select(badSelector).Sum()); }
catch (InvalidOperationException e) { Console.WriteLine(e.Message); }
Console.WriteLine(empty.Where(Factory.Test()).Select(Factory.Map()).Sum());

static class Factory
{
    public static Func<int, bool> Test()
    {
        Console.WriteLine("make test");
        return n => true;
    }

    public static Func<int, int> Map()
    {
        Console.WriteLine("make map");
        return n => n;
    }
}
"#,
        concat!(
            "Sequence cannot be null.\n",
            "make test\nSequence cannot be null.\n",
            "Sequence predicate cannot be null.\n",
            "Sequence selector cannot be null.\n",
            "make test\nmake map\n0\n"
        ),
    );
}

#[test]
fn invalid_predicates_and_non_numeric_sums_are_diagnosed() {
    let cases: Value = serde_json::from_str(include_str!("compatibility/cases.json")).unwrap();
    for (name, program) in [
        (
            "linq_sum_predicate",
            include_str!("compatibility/reject/linq_sum_predicate.csxx"),
        ),
        (
            "linq_sum_selector",
            include_str!("compatibility/reject/linq_sum_selector.csxx"),
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("Program.csxx"), program).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(directory.path())
            .args(["check", "Program.csxx"])
            .output()
            .unwrap();
        let code = cases["reject"][name]["csxx"].as_str().unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && error.contains(&format!("error {code}:")),
            "Expected {code} in {name}, got {output:?}"
        );
    }
}

#[test]
fn partial_classes_and_both_initializer_kinds_keep_lexical_imports() {
    profiles(
        include_str!("compatibility/match/partial_linq.csxx"),
        "4\n11\n8\n18\n",
    );
}

#[test]
fn linq_import_does_not_flow_into_a_different_partial_declaration() {
    let dir = tempfile::tempdir().unwrap();
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
        cmd.current_dir(dir.path()).args(["check", "App.csxx"]);
        cmd.output().unwrap()
    };
    let code = include_str!("compatibility/match/partial_linq.csxx");
    for legal in [false, true, false] {
        let program = if legal {
            code.to_owned()
        } else {
            code.replace("using System.Linq;", "").replacen(
                "namespace N {",
                "namespace N { using System.Linq;",
                1,
            )
        };
        fs::write(dir.path().join("App.csxx"), program).unwrap();
        let result = command();
        assert_eq!(result.status.success(), legal, "{result:?}");
        if !legal {
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("CSXX2026"),
                "{result:?}"
            );
        }
    }
}
