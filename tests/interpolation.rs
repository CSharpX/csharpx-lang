//! Exercise interpolation through type checking, native code generation and collection.
use std::{fs, process::Command};

fn run_both(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Program.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{profile:?}: {result:?}");
        assert_eq!(result.stdout, expected.as_bytes(), "{profile:?}");
    }
}

#[test]
fn adjacent_values_are_strings_including_a_single_nullable_operand() {
    run_both(
        include_str!("compatibility/match/interpolation.csxx"),
        "{3}:45:6\n0\n2\n4\nC:\\tmp\\6 \"ok\" {tag}\nrow\nn=12\n6\n0\n",
    );
}

#[test]
fn alignment_applies_to_each_converted_value_in_source_order() {
    run_both(
        include_str!("compatibility/match/interpolation_align.csxx"),
        "[Io    |   7|8]\n[  🚀][é  ][long]\n[   ][  True][-42 ]\n{  8}\n[  Io ][ 1.25]\n",
    );
}

#[test]
fn integer_formats_preserve_signedness_and_apply_before_alignment() {
    run_both(
        include_str!("compatibility/match/interpolation_format.csxx"),
        concat!(
            "[  0000002A][0043  ]/44\nFFFFFFFF ffffffffffffffff 0a 0\n",
            "4294967295 FFFFFFFFFFFFFFFF\n{  -00042} 0 42 42\n",
            "[00ff][FFFFFFFF][-002147483648]\n",
        ),
    );
}

#[test]
fn formatted_results_survive_collection_and_use_bounded_precision() {
    run_both(
        r#"using System;
int n = 1;
Console.WriteLine($"[{Work.Read(n++):X8}][{Work.Read(n++),-7:D4}][{n}]");
string wide = $"{long.MinValue:D99}";
Console.WriteLine(wide.Length);
Console.WriteLine(wide == long.MinValue.ToString("D99"));
Console.WriteLine($"{ulong.MaxValue:x99}" == ulong.MaxValue.ToString("x99"));
Console.WriteLine($"[{$"{(n > 0 ? 255 : 0):x4}",6}]");
try {
    Console.WriteLine($"{n++:D3}{Work.Fail(),8:X4}{n++:X}");
} catch (Exception error) {
    Console.WriteLine($"{error.Message}:{n:D2}");
}
static class Work {
    public static int Read(int value) {
        string text = "";
        for (int i = 0; i < 24; i++) text = $"{value:D2}{i:X}";
        return value + text.Length;
    }
    public static int Fail() { throw new Exception("stop"); }
}"#,
        "[00000005][0006   ][3]\n100\nTrue\nTrue\n[  00ff]\nstop:04\n",
    );
}

#[test]
fn escapes_comments_and_nested_expressions_keep_their_boundaries() {
    run_both(
        r#"using System;
int x = 2;
Console.WriteLine($"\x41\0\u00e9{{{(x) + 1}}}:\U0001F680:{null}");
Console.WriteLine($"[{x = 4}/{x == 4}/{1.25}/{5000000000L}]");
Console.WriteLine($"{"a,b".Split(",")[1]} - {new int[] { 7, 8 }[1]}");
Console.WriteLine($"line {x /* } */ +
    1 } end");
Console.WriteLine($@"{x}""{x + 1}""\n");
Console.WriteLine(@$"""quoted"" \{{{x}}}");
Console.WriteLine(@"a$""b" + $"" + @$"" + $@"");
Console.WriteLine($"outer{$""}end");
Console.WriteLine("\u007b\u007d");"#,
        "A\0é{3}:🚀:\n[4/True/1.25/5000000000]\nb - 8\nline 5 end\n4\"5\"\\n\n\"quoted\" \\{4}\na$\"b\nouterend\n{}\n",
    );
}

#[test]
fn effects_happen_once_in_source_order_and_survive_later_collections() {
    run_both(
        r#"using System;
int n = 0;
Console.WriteLine($"{Work.Read(n++)}/{Work.Read(n++)}/{Work.Read(n++)}");
Console.WriteLine($"[{Work.Read(n++),6}/{Work.Read(n++),-5}]");
try
{
    Console.WriteLine($"{n++,3}{Work.Fail(),-4}{n++,5}");
}
catch (Exception error)
{
    Console.WriteLine($"{error.Message}:{n}");
}
static class Work
{
    public static string Read(int value)
    {
        string text = "";
        for (int i = 0; i < 24; i++) text = $"{value}-{i}";
        return text;
    }
    public static string Fail() { throw new Exception("stop"); }
}"#,
        "0-23/1-23/2-23\n[  3-23/4-23 ]\nstop:6\n",
    );
}

#[test]
fn a_flat_template_does_not_generate_a_linear_depth_expression() {
    let source = format!(
        "System.Console.WriteLine($\"{}\".Length);",
        "{1}".repeat(512)
    );
    run_both(&source, "512\n");
}

#[test]
fn reject_invalid_escapes_unsupported_clauses_and_nonprintable_operands() {
    let dir = tempfile::tempdir().unwrap();
    for (value, diagnostic) in [
        (r#"$"x}"#, "CSXX1001"),
        (r#"$"x}""#, "CSXX1004"),
        (r#"$"{}""#, "CSXX1001"),
        (r#"$"\u007b""#, "CSXX1004"),
        (r#"$"\x7d""#, "CSXX1004"),
        (r#"$"\U0000007b""#, "CSXX1004"),
        (r#"$"\uD800{1}\uDC00""#, "CSXX1004"),
        (r#"$"{1:}""#, "CSXX1001"),
        (r#"$"{1:N2}""#, "interpolation format must be"),
        (r#"$"{1,8:G1}""#, "interpolation format must be"),
        (r#"$"{1:x-2}""#, "interpolation format must be"),
        (r#"$"{1:X2 }""#, "interpolation format must be"),
        (r#"$"{1:D\0}""#, "interpolation format must be"),
        (r#"$"{1:D100}""#, "precision must be between 0 and 99"),
        (
            r#"$"{1:x18446744073709551616}""#,
            "precision must be between 0 and 99",
        ),
        (r#"$"{1.5:X}""#, "format requires an integer"),
        (r#"$"{true:D}""#, "format requires an integer"),
        (r#"$"{"text",6:G}""#, "format requires an integer"),
        (r#"$"{null:X8}""#, "format requires an integer"),
        (r#"$"{1,args.Length}""#, "alignment must be a constant int"),
        (r#"$"{1,true}""#, "alignment must be a constant int"),
        (r#"$"{1,4L}""#, "alignment must be a constant int"),
        (r#"$"{1,32768}""#, "between -32767 and 32767"),
        (r#"$"{1,-32768}""#, "between -32767 and 32767"),
        (r#"$"{1,-2147483648}""#, "between -32767 and 32767"),
        (r#"$"{1,2147483647 + 1}""#, "CSXX2009"),
        (r#"$"{new int[] { 1 },5}""#, "CSXX2007"),
        (r#"$"{true ? 1 : 2}""#, "parenthesize a conditional"),
        (r#"$"""raw {1}""""#, "raw interpolated"),
        (r#"$$"plain""#, "invalid interpolation prefix"),
        (r#"$"{new int[] { 1 }}""#, "CSXX2007"),
    ] {
        fs::write(dir.path().join("Bad.csxx"), format!("var text = {value};")).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            result.status.code() == Some(1) && error.contains(diagnostic),
            "{value}: {error}"
        );
    }
}
