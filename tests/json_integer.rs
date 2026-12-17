//! Exercise integer reads from UTF-8 token ranges in native JSON consumers.
use std::{fs, process::Command};

fn run_both(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Program.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Program.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{profile:?}: {output:?}"
        );
    }
}

#[test]
fn signed_boundaries_preserve_raw_text_and_adjacent_tokens() {
    run_both(
        r#"using System;
using System.Text.Json;

// A multibyte prefix makes UTF-16 positions differ from byte offsets.
string prefix = " \n{\"🚀\":\"é\",\"values\":[";
var values = JsonDocument.Parse(prefix + "-0,0,999999999,1000000000,-2147483648,2147483647," +
    "-9223372036854775808,9223372036854775807,7 \t],\"after\":-12}\r\n").RootElement["values"];
Console.WriteLine(values[0].GetInt32());
Console.WriteLine(values[0].GetInt64());
Console.WriteLine(values[0].GetRawText());
Console.WriteLine(values[1].GetInt32());
Console.WriteLine(values[2].GetInt32());
Console.WriteLine(values[3].GetInt32());
Console.WriteLine(values[4].GetInt32());
Console.WriteLine(values[4].GetInt64());
Console.WriteLine(values[5].GetInt32());
Console.WriteLine(values[6].GetInt64());
Console.WriteLine(values[7].GetInt64());
Console.WriteLine(values[8].GetInt32());
Console.WriteLine(values[6].GetRawText());
Console.WriteLine(JsonElement.Parse("-9").GetInt32());
Console.WriteLine(JsonSerializer.Deserialize<long>(" \r\n-2147483649\t"));

var row = JsonSerializer.Deserialize<Row>("{\"Tag\":\"🚀\",\"Id\":-2147483648,\"Size\":9223372036854775807}");
Console.WriteLine(row == new Row(int.MinValue, long.MaxValue));
record Row(int Id, long Size);
"#,
        concat!(
            "0\n0\n-0\n0\n999999999\n1000000000\n",
            "-2147483648\n-2147483648\n2147483647\n",
            "-9223372036854775808\n9223372036854775807\n7\n",
            "-9223372036854775808\n-9\n-2147483649\nTrue\n",
        ),
    );
}

#[test]
fn integer_errors_do_not_truncate_or_consume_the_next_value() {
    run_both(
        r#"using System;
using System.Text.Json;

var wide = JsonElement.Parse("[2147483648,-2147483649,9007199254740993]");
foreach (var item in wide.EnumerateArray()) {
    try { item.GetInt32(); return 1; }
    catch (JsonException ex) {
        if (ex.Message != "Expected a 32-bit integer.") return 2;
    }
    Console.WriteLine(item.GetInt64());
}

string[] invalid = {
    "9223372036854775808", "-9223372036854775809", "18446744073709551616",
    "-18446744073709551617", "9999999999999999999999999999999999999999999999",
    "1.0", "-0.0", "0.25", "1e0", "12E+2", "-3e-1", "0e999",
    "\"42\"", "\"-0\"", "true", "false", "null", "[]", "{\"n\":42}"
};
foreach (string text in invalid) {
    var array = JsonElement.Parse("[\"é🚀\"," + text + ",-17]");
    var item = array[1];
    bool number = item.ValueKind == "Number";
    string shape = "Expected Number, found " + item.ValueKind + ".";
    try { item.GetInt32(); return 3; }
    catch (JsonException ex) {
        if (ex.Message != (number ? "Expected a 32-bit integer." : shape)) return 4;
    }
    try { item.GetInt64(); return 5; }
    catch (JsonException ex) {
        if (ex.Message != (number ? "Expected a 64-bit integer." : shape)) return 6;
    }
    if (item.GetRawText() != text || array[2].GetInt64() != -17L) return 7;
}
try { JsonSerializer.Deserialize<long[]>("[1,-9223372036854775809,2]"); return 8; }
catch (JsonException ex) { Console.WriteLine(ex.Message); }
try { JsonSerializer.Deserialize<Row>("{\"Id\":2147483648,\"Size\":3}"); return 9; }
catch (JsonException ex) { Console.WriteLine(ex.Message); }
Console.WriteLine("OK");
return 0;
record Row(int Id, long Size);
"#,
        concat!(
            "2147483648\n-2147483649\n9007199254740993\n",
            "Expected a 64-bit integer.\nExpected a 32-bit integer.\nOK\n",
        ),
    );
}
