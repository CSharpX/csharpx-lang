//! Compile native JSON consumers in both profiles, collecting at every safepoint.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

fn run_both(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("App.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "App.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_GC_STATS", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(result.status.success(), "{profile:?}: {stderr}");
        assert_eq!(
            String::from_utf8_lossy(&result.stdout),
            expected,
            "{profile:?}: {stderr}"
        );
        assert!(!stderr.contains("invalid debug info"), "{stderr}");
        let collections = stderr
            .split_whitespace()
            .find_map(|s| s.strip_prefix("collections=")?.parse::<usize>().ok())
            .unwrap();
        assert!(collections > 10, "{stderr}");
    }
}

#[test]
fn string_comparison_decodes_only_the_selected_token_under_gc_pressure() {
    run_both(
        r#"using System;
using System.Text.Json;

var obj = JsonElement.Parse("{\"name\":false,\"n\\u0061me\":\"a\\u0000b\",\"\":\"\",\"x\":17}");
var value = obj["name"];
Console.WriteLine(value.ValueEquals("a\0b"));
Console.WriteLine(value.ValueEquals("a"));
Console.WriteLine(value.ValueEquals("a\0b!"));
Console.WriteLine(obj[""].ValueEquals(null));
try { obj["x"].ValueEquals("17"); return 1; }
catch (JsonException ex) { Console.WriteLine(ex.Message); }
string json = "[\"a\\t\\n\\r\\b\\f\\/\\\\\\\"b\",\"\\u03bb\\ud83d\\ude80!\",\"end\\u00e9\",\"é\"]";
foreach (var item in JsonElement.Parse(json).EnumerateArray()) {
    string expected = item.GetString();
    if (!item.ValueEquals(expected) || item.ValueEquals(expected + "x") ||
        item.ValueEquals("") || item.ValueEquals("x" + expected)) return 2;
}
// Keep the old element alive across new documents, and compare against
// dynamically allocated text after adjacent escaped name lookups.
for (int i = 0; i < 12; i++) {
    string suffix = i.ToString();
    var next = JsonElement.Parse("{\"k\\u0000" + suffix + "\":\"\\u0000" + suffix + "\"}");
    if (!next["k\0" + suffix].ValueEquals("\0" + suffix) || !value.ValueEquals("a\0b")) return 3;
}
Console.WriteLine("ok");
return 0;"#,
        "True\nFalse\nFalse\nTrue\nExpected String, found Number.\nok\n",
    );
}

#[test]
fn nested_views_retain_their_source_and_index() {
    run_both(
        r#"using System;
using System.Text.Json;
JsonElement child = Reader.Load("42");
for (int i = 0; i < 50; i++) {
    JsonDocument.Parse("[" + i + "]");
}
Console.WriteLine(child.ValueKind);
Console.WriteLine(child.GetRawText());
Console.WriteLine(string.Join(",", child.GetPropertyNames()));
Console.WriteLine(child.GetProperty("score").GetInt32());
Console.WriteLine(child.TryGetProperty("absent", out var missing) || missing != null);
Console.WriteLine(child.TryGetProperty("rows", out var rows));
Console.WriteLine(rows.GetArrayLength());
Console.WriteLine(rows.GetElement(0).GetBoolean());
Console.WriteLine(rows[1].GetString() == null);
Console.WriteLine(child["rows"][2]["name"].GetString());
foreach (var pair in child.EnumerateObject()) {
    Console.WriteLine(pair.Key + "=" + pair.Value.ValueKind);
}
foreach (var item in rows.EnumerateArray()) {
    Console.WriteLine(item.ValueKind);
}
static class Reader {
    public static JsonElement Load(string value) {
        string text = " \r\n{ \"nested\": {\"score\":0, \"rows\":[false,null,{\"name\":\"\\uD83D\\uDE80\"}], \"\\u0073core\":" + value + "} }\t";
        return JsonDocument.Parse(text).RootElement["nested"];
    }
}"#,
        concat!(
            "Object\n",
            "{\"score\":0, \"rows\":[false,null,{\"name\":\"\\uD83D\\uDE80\"}], \"\\u0073core\":42}\n",
            "score,rows,score\n42\nFalse\nTrue\n3\nFalse\nTrue\n🚀\n",
            "score=Number\nrows=Array\nscore=Number\nFalse\nNull\nObject\n",
        ),
    );
}

#[test]
fn round_trip_scalars_arrays_and_dictionaries() {
    run_both(
        r#"using System;
using System.Collections.Generic;
using System.Text.Json;
string text = JsonSerializer.Deserialize<string>("\"\\u0000\\b\\f\\n\\r\\t\\\"\\\\\\/\\u00e9\\u263a\\ud83d\\ude80\"");
Console.WriteLine(text == "\0\b\f\n\r\t\"\\/é☺🚀");
string escaped = JsonSerializer.Serialize(text);
Console.WriteLine(escaped);
Console.WriteLine(JsonSerializer.Deserialize<string>(escaped) == text);
Console.WriteLine(JsonSerializer.Deserialize<string>("null") == null);
Console.WriteLine(JsonSerializer.Deserialize<bool>("true"));
Console.WriteLine(JsonSerializer.Deserialize<int>("-2147483648"));
Console.WriteLine(JsonSerializer.Deserialize<long>("9223372036854775807"));
Console.WriteLine(JsonSerializer.Deserialize<double>("-1.25E+2"));
Console.WriteLine(JsonSerializer.Serialize(0.25f));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<JsonElement>(" [1, 2] ")));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<bool[]>("[true,false]")));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<int[]>("[-1,2]")));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<long[]>("[-9223372036854775808,0]")));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<double[]>("[0.5,2.25,1e-2]")));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<string[]>("[\"x\",null,\"y\"]")));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<JsonElement[]>("[{\"k\":[]},null,42]")));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<string[]>("null")));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<int[]>("[]")));
var headers = JsonSerializer.Deserialize<Dictionary<string,string>>("{\"v\":null,\"v\":\"ok\"}");
headers["a\"b"] = "c\\d";
Console.WriteLine(JsonSerializer.Serialize(headers));
var body = JsonSerializer.Deserialize<Dictionary<string, JsonElement>>("{\"done\":true}");
body["values"] = JsonSerializer.Deserialize("[1,2]");
Console.WriteLine(JsonSerializer.Serialize(body));
JsonElement[] mixed = {
    JsonSerializer.SerializeToElement(true),
    JsonSerializer.SerializeToElement(3),
    JsonSerializer.SerializeToElement(1234567890123L),
    JsonSerializer.SerializeToElement(0.5f),
    JsonSerializer.SerializeToElement(-1.25),
    JsonSerializer.SerializeToElement("value")
};
Console.WriteLine(JsonSerializer.Serialize(mixed));
Console.WriteLine(JsonSerializer.Deserialize<Dictionary<string, JsonElement>>("null") == null);"#,
        concat!(
            "True\n\"\\u0000\\u0008\\u000c\\u000a\\u000d\\u0009\\\"\\\\/é☺🚀\"\nTrue\nTrue\n",
            "True\n-2147483648\n9223372036854775807\n-125\n0.25\n[1, 2]\n",
            "[true,false]\n[-1,2]\n[-9223372036854775808,0]\n[0.5,2.25,0.01]\n",
            "[\"x\",null,\"y\"]\n[{\"k\":[]},null,42]\nnull\n[]\n",
            "{\"v\":\"ok\",\"a\\\"b\":\"c\\\\d\"}\n{\"done\":true,\"values\":[1,2]}\n",
            "[true,3,1234567890123,0.5,-1.25,\"value\"]\nTrue\n",
        ),
    );
}

#[test]
fn malformed_text_depth_and_invalid_operations_throw_json_exception() {
    let cases = [
        "",
        " \t",
        "\u{feff}true",
        "TRue",
        "nul",
        "null false",
        "[]\0",
        "//x\n1",
        "NaN",
        "Infinity",
        "+1",
        "01",
        "-00",
        "-",
        ".5",
        "1.",
        "1e",
        "1e+",
        "1e+--2",
        "[",
        "[,]",
        "[1,]",
        "[1 2]",
        "{1:true}",
        "{\"x\"1}",
        "{\"x\":}",
        "{\"x\":1,}",
        "\"abc",
        "\"abc\\",
        "\"a\nb\"",
        "\"a\0b\"",
        r#""\x01""#,
        r#""\u12x4""#,
        r#""\ud800""#,
        r#""\udfff""#,
        r#""\ud800\u0020""#,
        r#"{"\ud800":0}"#,
    ];
    let mut source = r#"using System;
using System.Text.Json;
string[] invalid = "#
        .to_owned();
    source.push_str("{null");
    for case in cases {
        source.push(',');
        source.push_str(&serde_json::to_string(case).unwrap());
    }
    source.push_str(
        r#"};
int caught = 0;
foreach (var item in invalid) {
    try {
        JsonDocument.Parse(item);
        Console.WriteLine("accepted: " + item);
    } catch (JsonException error) {
        if (error.Message.Contains("byte")) caught++;
    }
}
Console.WriteLine(caught == invalid.Length);
string deep = "0";
for (int i = 0; i < 64; i++) deep = "[" + deep + "]";
Console.WriteLine(JsonElement.Parse(deep).GetArrayLength());
try { JsonDocument.Parse("[" + deep + "]"); }
catch (JsonException error) { Console.WriteLine(error.Message); }
double zero = 0.0;
var empty = JsonElement.Parse("{}");
caught = 0;
"#,
    );
    let operations = [
        r#"empty.GetProperty("absent")"#,
        "empty.GetProperty(null)",
        "empty.GetArrayLength()",
        "empty.GetString()",
        "empty.GetBoolean()",
        r#"JsonElement.Parse("[]").GetElement(-1)"#,
        r#"JsonElement.Parse("[1]").GetElement(1)"#,
        r#"JsonSerializer.Deserialize<int>("2147483648")"#,
        r#"JsonSerializer.Deserialize<long>("-9223372036854775809")"#,
        r#"JsonSerializer.Deserialize<long>("1.5")"#,
        r#"JsonSerializer.Deserialize<double>("1e999")"#,
        r#"JsonSerializer.Deserialize<int[]>("[1,null]")"#,
        r#"JsonSerializer.Deserialize<string[]>("[false]")"#,
        r#"JsonSerializer.Deserialize<bool>("null")"#,
        "JsonSerializer.Serialize(zero / zero)",
        "JsonSerializer.Serialize(1.0 / zero)",
    ];
    for operation in operations {
        source.push_str(&format!(
            "try {{ {operation}; }} catch (JsonException ex) {{ caught++; }}\n"
        ));
    }
    source.push_str("Console.WriteLine(caught);");
    run_both(
        &source,
        &format!(
            "True\n1\nJSON nesting exceeds 64 levels at byte 64.\n{}\n",
            operations.len()
        ),
    );
}

#[test]
fn type_checker_enforces_json_contracts_and_protects_native_offsets() {
    let dir = tempfile::tempdir().unwrap();
    for (source, code) in [
        (
            r#"var f = new JsonElement("[]", new int[5], 0);"#,
            "CSXX2008",
        ),
        (
            r#"var e = JsonElement.Parse("0"); e.slots[0] = 2;"#,
            "CSXX2017",
        ),
        (r#"var e = JsonElement.Parse("[]"); e[0] = e;"#, "CSXX2010"),
        (r#"var e = JsonElement.Parse("[]")[false];"#, "CSXX2023"),
        (
            r#"JsonSerializer.Deserialize<JsonDocument>("{}");"#,
            "CSXX2023",
        ),
        (
            r#"JsonSerializer.Deserialize<int,string>("0");"#,
            "CSXX2023",
        ),
        (
            r#"JsonSerializer.Deserialize<Dictionary<string,int>>("{}");"#,
            "CSXX2023",
        ),
    ] {
        let text = format!("using System.Text.Json; using System.Collections.Generic;\n{source}");
        fs::write(dir.path().join("Bad.csxx"), text).unwrap();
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
fn json_example_reads_a_utf8_file_and_reports_invalid_tasks() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["Json.csxxproj", "Program.csxx"] {
        fs::copy(format!("examples/Json/{file}"), dir.path().join(file)).unwrap();
    }
    let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .arg("build")
        .arg(dir.path())
        .arg("--release")
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    let run = |input: &str| {
        let path = dir.path().join("tasks.json");
        fs::write(&path, input).unwrap();
        Command::new(dir.path().join(format!("bin/Release/Json{EXE_SUFFIX}")))
            .arg(path)
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap()
    };
    let valid = run(r#"{"project":"Ship \"🚀\"","tasks":[{"done":false},{"done":true}]}"#);
    assert!(valid.status.success(), "{valid:?}");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&valid.stdout).unwrap(),
        serde_json::json!({"project": "Ship \"🚀\"", "completed": 1, "total": 2})
    );
    let invalid = run(r#"{"project":"Preview","tasks":[{"done":"yes"}]}"#);
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("Expected a boolean."));

    // Feed the serialized report to a fresh process. Do not trust invalid
    // counts or an earlier malformed occurrence of a duplicate property.
    use std::io::Write;
    use std::process::Stdio;
    let report = |input: &[u8]| {
        let mut child = Command::new(dir.path().join(format!("bin/Release/Json{EXE_SUFFIX}")))
            .arg("--report")
            .env("CSXX_GC_STRESS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    };
    let summary = report(&valid.stdout);
    assert!(summary.status.success(), "{summary:?}");
    assert_eq!(
        String::from_utf8(summary.stdout).unwrap(),
        "Ship \"🚀\" completed 1 of 2 tasks.\n"
    );
    for input in [
        r#"{"project":"Ship","completed":3,"total":2}"#,
        r#"{"project":"Ship","completed":false,"completed":1,"total":2}"#,
        r#"{"project":" "}"#,
        "null",
        "",
    ] {
        let output = report(input.as_bytes());
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty() && !output.stderr.is_empty());
    }
}
