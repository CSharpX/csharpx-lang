//! Exercise the public text APIs through the native runtime in both profiles.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

fn run_both(source: &str, expected: &str, minimum_collections: usize) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Text.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Text.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_GC_STATS", "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{profile:?}: {result:?}");
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            expected,
            "{profile:?}"
        );
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(!stderr.contains("invalid debug info"), "{stderr}");
        let collections = stderr
            .split_whitespace()
            .find_map(|stat| stat.strip_prefix("collections=")?.parse::<usize>().ok())
            .unwrap();
        assert!(collections >= minimum_collections, "{stderr}");
    }
}

#[test]
fn aligned_text_preserves_utf16_lengths_nuls_and_gc_roots_at_the_width_limit() {
    run_both(
        r#"using System;
string value = "🚀\0é";
Console.WriteLine($"[{value, +6}][{value,-6}][{value,4}][{value,-1}]");
Console.WriteLine($"[{null,2}][{0u,(byte)3}][{42,-(1 << 2)}]");
string saved = "";
for (int i = 0; i < 32; i++) {
    string padded = $"{value,32767}|{value,-32767}";
    if (i == 0) saved = padded;
}
Console.WriteLine(saved.Length);
Console.WriteLine(saved.Substring(32763, 9) == value + "|" + value);
Console.WriteLine(saved.Substring(0, 1) + "/" + saved.Substring(saved.Length - 1));"#,
        "[  🚀\0é][🚀\0é  ][🚀\0é][🚀\0é]\n[  ][  0][42  ]\n65535\nTrue\n / \n",
        30,
    );
}

#[test]
fn utf16_slices_unicode_whitespace_and_ordinal_matching() {
    run_both(
        r#"using System;
string text = " \t\u00a0\u2003A\U0001F680\u00e9\0Z\u3000\r\n".Trim();
Console.WriteLine(text.Length);
Console.WriteLine(text.Substring(1, 2));
Console.WriteLine(text.Substring(3));
Console.WriteLine(text.Substring(6) == "" && text.Substring(6, 0) == "");
Console.WriteLine(text.Contains("\0Z") && text.Contains("") && !text.Contains("a"));
Console.WriteLine(text.Contains("e\u0301"));
Console.WriteLine("\u200b X \u200b".Trim().Length);
Console.WriteLine("\t\u0085\u2028\u2029 ".Trim().Length);
Console.WriteLine(text.Replace("\U0001F680\u00e9", "XY").Replace("\0", "/"));
Console.WriteLine("aaaaa".Replace("aa", "b"));
Console.WriteLine("abcabc".Replace("bc", null));
Console.WriteLine("aa".Replace("a", "aa").Length);
Console.WriteLine(text.Length);"#,
        "6\n\u{1f680}\n\u{e9}\0Z\nTrue\nTrue\nFalse\n5\n0\nAXY/Z\nbba\naa\n4\n6\n",
        0,
    );
}

#[test]
fn split_and_join_preserve_empty_fields_and_embedded_nuls() {
    run_both(
        r#"using System;
string absent = null;
var parts = "::first::::last::".Split("::");
Console.WriteLine(parts.Length);
Console.WriteLine(string.Join("|", parts));
var pair = "a\0b\0c".Split("\0");
Console.WriteLine(System.String.Join("\0>", pair));
Console.WriteLine(String.Join("/", "a\U0001F680b\U0001F680".Split("\U0001F680")));
Console.WriteLine("".Split(":").Length);
Console.WriteLine("x y".Split("")[0] + ":" + "x y".Split(absent)[0]);
string[] nullable = { "alpha", null, "beta", null };
Console.WriteLine(string.Join("-", nullable));
Console.WriteLine(string.Join(absent, nullable));
Console.WriteLine(string.Join(",", new string[0]).Length);
Console.WriteLine(string.Join("/", new string[1]).Length);
string delimiter = "ababababababababac";
string record = "abab" + delimiter + delimiter + "abab";
Console.WriteLine(record.Contains(delimiter) && !record.Contains(delimiter + "z"));
Console.WriteLine(record.Replace(delimiter, "!"));
Console.WriteLine(string.Join("|", record.Split(delimiter)));"#,
        concat!(
            "5\n|first||last|\na\0>b\0>c\na/b/\n1\nx y:x y\nalpha--beta-\nalphabeta\n0\n0\n",
            "True\nabab!!abab\nabab||abab\n",
        ),
        0,
    );
}

#[test]
fn integer_parsing_preserves_width_and_clears_outputs_on_failure() {
    run_both(
        r#"using System;
string[] cases = {
    " \t+0012\r\n", "-2147483648", "2147483647", "-2147483649", "2147483648",
    "-9223372036854775808", "9223372036854775807"
};
foreach (string text in cases) {
    bool fits = int.TryParse(text, out var small);
    bool wide = long.TryParse(text, out long large);
    Console.WriteLine(fits + ":" + small + "/" + wide + ":" + large);
}
string[] invalid = { null, "", "  ", "-", "+ 3", "1.5", "2e4", "1\0x", "1,000",
                     "0x30", "-9223372036854775809", "9223372036854775808" };
foreach (var input in invalid) {
    int a = 99;
    long b = 99;
    if (System.Int32.TryParse(input, out a) || System.Int64.TryParse(input, out b)
        || a != 0 || b != 0) return 1;
}
int number;
if (!Int32.TryParse("7", out number) || !Int64.TryParse("8", out var big)) return 2;
Console.WriteLine(number + big);
int[] slots = { -1, -2, -3 };
int index = 0;
int.TryParse(cases[index++], out slots[index++]);
Console.WriteLine(index + ":" + slots[0] + ":" + slots[1] + ":" + slots[2]);
return 0;"#,
        concat!(
            "True:12/True:12\n",
            "True:-2147483648/True:-2147483648\n",
            "True:2147483647/True:2147483647\n",
            "False:0/True:-2147483649\n",
            "False:0/True:2147483648\n",
            "False:0/True:-9223372036854775808\n",
            "False:0/True:9223372036854775807\n",
            "15\n2:-1:12:-3\n",
        ),
        0,
    );
}

#[test]
fn call_operands_and_split_arrays_survive_later_collections() {
    // The loop allocates only through Split. Keep its first result alive
    // across later polls, including the individual managed string elements.
    run_both(
        r#"using System;
int order = 0;
var replaced = Probe.Mark(ref order, 1, "a2a").Replace(
    Probe.Mark(ref order, 2, "a"), Probe.Mark(ref order, 3, "b"));
Console.WriteLine(replaced);
Console.WriteLine(string.Join(Probe.Mark(ref order, 4, ":"),
                              Probe.Mark(ref order, 5, "i/j").Split("/")));
Console.WriteLine(order);
string[] saved = null;
for (int i = 0; i < 128; i++) {
    var row = "left<>right".Split("<>");
    if (i == 0) saved = row;
}
Console.WriteLine(saved[0].Substring(1) + ":" + saved[1]);

static class Probe {
    public static string Mark(ref int order, int digit, string value) {
        order = order * 10 + digit;
        for (int i = 0; i < 3; i++) {
            var garbage = new int[128];
        }
        return value + digit;
    }
}"#,
        "b3a1\ni:4j5\n12345\neft:right\n",
        120,
    );
}

#[test]
fn invalid_signatures_and_unassigned_outputs_are_rejected_during_check() {
    let dir = tempfile::tempdir().unwrap();
    for (source, code) in [
        (r#""x".Trim(1);"#, "CSXX2008"),
        (r#""x".Substring(0L);"#, "CSXX2003"),
        (r#""x".Substring(1, 2, 3);"#, "CSXX2008"),
        (r#""x".Contains(1);"#, "CSXX2003"),
        (r#""x".Replace("x");"#, "CSXX2008"),
        (r#""x".Split(1);"#, "CSXX2003"),
        (r#"string.Join(",", new int[2]);"#, "CSXX2003"),
        (r#"int.TryParse("4", out long n);"#, "CSXX2021"),
        (r#"long.TryParse("4", out int n);"#, "CSXX2021"),
        (r#"int n = 4; int.TryParse("4", ref n);"#, "CSXX2003"),
        (r#"int n = 4; int.TryParse("4", n);"#, "CSXX2003"),
        (r#"int.TryParse(4, out var n);"#, "CSXX2003"),
        (
            r#"int.TryParse("4", out new C().Value); class C { public int Value { get; set; } }"#,
            "CSXX2021",
        ),
        (
            r#"bool b = args.Length > 0 && int.TryParse(args[0], out var n); n++;"#,
            "CSXX2021",
        ),
        (r#"{ int.TryParse("4", out var n); } n++;"#, "CSXX2005"),
        (
            r#"using System; Int32.TryParse("4", out var n); class Int32 {}"#,
            "CSXX2008",
        ),
        (
            r#"using System; String.Join(",", args); class String {}"#,
            "CSXX2008",
        ),
    ] {
        fs::write(dir.path().join("Bad.csxx"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{source}: {result:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains(code), "{source}: {error}");
    }
}

#[test]
fn invalid_ranges_and_null_operands_fail_cleanly_in_native_code() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Bad.csxx"),
        r#"using System;
string input = "A\U0001F680B";
string absent = null;
string[] missing = null;
if (args[0] == "negative") input.Substring(-1);
if (args[0] == "count") input.Substring(1, -1);
if (args[0] == "overflow") input.Substring(1, 2147483647);
if (args[0] == "start") input.Substring(2);
if (args[0] == "end") input.Substring(0, 2);
if (args[0] == "receiver") absent.Trim();
if (args[0] == "needle") input.Contains(absent);
if (args[0] == "empty") input.Replace("", "a");
if (args[0] == "array") string.Join(",", missing);"#,
    )
    .unwrap();
    let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["build", "--release", "Bad.csxx"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    for (case, message) in [
        ("negative", "substring start out of range"),
        ("count", "substring length out of range"),
        ("overflow", "substring length out of range"),
        ("start", "substring splits a UTF-16 surrogate pair"),
        ("end", "substring splits a UTF-16 surrogate pair"),
        ("receiver", "null string reference"),
        ("needle", "null string reference"),
        ("empty", "cannot replace an empty string"),
        ("array", "null array reference"),
    ] {
        let result = Command::new(dir.path().join(format!("bin/Release/Bad{EXE_SUFFIX}")))
            .arg(case)
            .env_remove("CSXX_GC_STATS")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "{case}: {result:?}");
        assert_eq!(
            String::from_utf8_lossy(&result.stderr).trim(),
            format!("CSharpX runtime error: {message}"),
            "{case}: {result:?}"
        );
    }
}
