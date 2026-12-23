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
fn number_format_defaults_to_invariant_separators() {
    run_both(
        include_str!("compatibility/match/interpolation_format_number.csxx"),
        "1,234.00\n",
    );
}

#[test]
fn number_formats_group_after_rounding_and_preserve_integer_width() {
    run_both(
        include_str!("compatibility/match/interpolation_grouped.csxx"),
        concat!(
            "1,234.00\n[     1,235][-1,236.00 ]255.0\n",
            "0 999.00 1,000.00 -1,000.000\n",
            "-2,147,483,648 4,294,967,295.0 -9,223,372,036,854,775,808.00 ",
            "18,446,744,073,709,551,615.00\n",
            "1,000.12 999.88 1,000 -2 -0.00\nNaN Infinity -Infinity\n",
            "18,446,744,073,709,551,615.000\n999.875\n",
        ),
    );
}

#[test]
fn number_formats_handle_extreme_precision_and_recover_after_invalid_specifiers() {
    run_both(
        r#"using System;
double huge = double.Parse("-1.7976931348623157E+308");
string large = $"{huge:N99}";
Console.WriteLine(large.Length);
Console.WriteLine(large.Substring(0, 16));
Console.WriteLine(large.Substring(412, 4));
string exact = $"{ulong.MaxValue:n00099}";
Console.WriteLine(exact.Length);
Console.WriteLine(exact == ulong.MaxValue.ToString("N99"));
float f = -0.0f;
string absent = null;
Console.WriteLine($"{f:N} {f:N0} {f.ToString(absent) == f.ToString()}");
int n = 1000;
foreach (var spec in new string[] { "N100", "n-", "N2\0", "N 1" }) {
    try { Console.WriteLine(n.ToString(spec)); }
    catch (FormatException) { Console.WriteLine($"{n++:N0}"); }
    try { Console.WriteLine(f.ToString(spec)); }
    catch (FormatException) { Console.WriteLine($"{f:N1}"); }
}"#,
        concat!(
            "512\n-179,769,313,486\n.000\n126\nTrue\n-0.00 -0 True\n",
            "1,000\n-0.0\n1,001\n-0.0\n1,002\n-0.0\n1,003\n-0.0\n",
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
        (r#"$"{1:C2}""#, "interpolation format must be"),
        (r#"$"{1:n-1}""#, "interpolation format must be"),
        (r#"$"{1:N2x}""#, "interpolation format must be"),
        (r#"$"{1:N0100}""#, "precision must be between 0 and 99"),
        (r#"$"{true:N2}""#, "format requires a numeric value"),
        (r#"$"{"text":n}""#, "format requires a numeric value"),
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
        (
            "$\"\"\"raw\n{1}\n\"\"\"",
            "multi-line raw string opening line cannot contain non-whitespace text",
        ),
        (
            "$\"\"\"\nraw {1}\n  \"\"\"",
            "less indentation than the closing delimiter",
        ),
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
