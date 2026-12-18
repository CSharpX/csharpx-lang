//! Native positional record JSON contracts in both optimization profiles.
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
            .env("CSXX_GC_STATS", "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{profile:?}: {stderr}"
        );
        let collections = stderr
            .split_whitespace()
            .find_map(|s| s.strip_prefix("collections=")?.parse::<usize>().ok())
            .unwrap();
        assert!(collections > 10, "{profile:?}: {stderr}");
    }
}

#[test]
fn record_arguments_run_once_and_namespace_contracts_survive_await() {
    run_both(
        r#"using System;
using System.Text.Json;
using System.Threading.Tasks;

int index = 0;
var rows = new[] { new West.Row(1, "first"), new West.Row(2, "second") };
string body = JsonSerializer.Serialize(rows[index++]);
var element = JsonSerializer.SerializeToElement(rows[index++]);
Console.WriteLine(index);
string[] bodies = { body, element.GetRawText() };
int next = 0;
var first = JsonSerializer.Deserialize<West.Row>(bodies[next++]);
var second = JsonSerializer.Deserialize<West.Row>(bodies[next++]);
Console.WriteLine(next);
Console.WriteLine(first == rows[0] && second == rows[1]);

for (int i = 0; i < 12; i++)
{
    string text = "line\nquote\"slash\\nul\0\u03a9" + i;
    var wire = JsonSerializer.Serialize(new East.Row(text, true));
    var item = JsonSerializer.Deserialize<East.Row>(wire);
    var value = JsonSerializer.SerializeToElement(item);
    await Task.Delay(1);
    if (item.Text != text || !item.Enabled) return 1;
    if (value.GetProperty("Text").GetString() != text) return 2;
}
Console.WriteLine(element.GetProperty("Name").GetString());
Console.WriteLine(first.Name);
return 0;

namespace West { public record Row(int Id, string Name); }
namespace East { public record Row(string Text, bool Enabled); }
"#,
        "2\n2\nTrue\nsecond\nfirst\n",
    );
}

#[test]
fn record_defaults_decoded_keys_and_null_references_round_trip() {
    run_both(
        r#"using System;
using System.Text.Json;

var defaults = JsonSerializer.Deserialize<Reading>("{}");
Console.WriteLine(defaults == new Reading(0, 0L, 0.0, false, null, null));
string wire = "{\"id\":99,\"Id\":2,\"\\u0049d\":3,\"Total\":9223372036854775807,\"Ratio\":1.25e-1,\"Kind\":null,\"Other\":{\"Note\":1},\"Note\":\"a\",\"Note\":\"b\"}";
var read = JsonSerializer.Deserialize<Reading>(wire);
Console.WriteLine(read == new Reading(3, long.MaxValue, 0.125, false, null, "b"));
Console.WriteLine(JsonSerializer.Deserialize<Reading>(JsonSerializer.Serialize(read)) == read);
Console.WriteLine(JsonSerializer.Deserialize<Reading>("{\"Id\":4,\"\\u0049d\":7}").Id);
Console.WriteLine(JsonSerializer.Serialize(new Empty()));
Console.WriteLine(JsonSerializer.Deserialize<Empty>("{\"extra\":42}") == new Empty());
try { JsonSerializer.Deserialize<Empty>("[]"); }
catch (JsonException) { Console.WriteLine("wrong root"); }
Reading absent = JsonSerializer.Deserialize<Reading>("null");
Console.WriteLine(absent == null);
Console.WriteLine(JsonSerializer.Serialize(absent));
Console.WriteLine(JsonSerializer.SerializeToElement(absent).ValueKind);

record Reading(int Id, long Total, double Ratio, bool Active, string Kind, string? Note);
record Empty();
"#,
        "True\nTrue\nTrue\n7\n{}\nTrue\nwrong root\nTrue\nnull\nNull\n",
    );
}

#[test]
fn incompatible_record_payloads_throw_json_exception() {
    run_both(
        r#"using System;
using System.Text.Json;
string[] invalid = {
    "{", "[]", "true", "42", "\"text\"",
    "{\"Id\":null}", "{\"Id\":1.5}", "{\"Id\":2147483648}", "{\"Id\":7,\"Id\":false}",
    "{\"Id\":false,\"\\u0049d\":7}",
    "{\"Total\":-9223372036854775809}", "{\"Ratio\":1e999}",
    "{\"Active\":1}", "{\"Name\":{}}", "{\"Name\":[1]}"
};
int rejected = 0;
foreach (string wire in invalid)
{
    try { JsonSerializer.Deserialize<Reading>(wire); }
    catch (JsonException) { rejected++; }
}
Console.WriteLine(rejected == invalid.Length);
try { JsonSerializer.Serialize(new Reading(1, 2L, double.Parse("NaN"), true, null)); }
catch (JsonException) { Console.WriteLine("nonfinite"); }
Console.WriteLine(JsonSerializer.Deserialize<Reading>("{\"Id\":42}").Id);

record Reading(int Id, long Total, double Ratio, bool Active, string? Name);
"#,
        "True\nnonfinite\n42\n",
    );
}

#[test]
fn record_structs_keep_value_snapshots_and_strings_across_await() {
    run_both(
        r#"using System;
using System.Text.Json;
using System.Threading.Tasks;

int index = 0;
var values = new[] { new Live.Row(1, "one"), new Live.Row(2, "two") };
string wire = JsonSerializer.Serialize(values[index++]);
var view = JsonSerializer.SerializeToElement(values[index++]);
Console.WriteLine(index);
Console.WriteLine(wire);
var mutable = JsonSerializer.Deserialize<Live.Row>(wire);
var snapshot = mutable;
mutable.Id = 5;
mutable.Label = "changed";
Console.WriteLine(snapshot == values[0]);
Console.WriteLine(JsonSerializer.Serialize(mutable));
Console.WriteLine(view.GetProperty("Label").GetString());
string[] bodies = { "{\"Id\":7,\"\\u0049d\":8,\"active\":true,\"Other\":[{}]}", "{}" };
int next = 0;
var row = JsonSerializer.Deserialize<Saved.Row>(bodies[next++]);
Console.WriteLine(row == new Saved.Row(8, 0L, 0.0, false, null));
Console.WriteLine(JsonSerializer.Deserialize<Saved.Row>(bodies[next++]) == default(Saved.Row));
Console.WriteLine(next);
for (int i = 0; i < 12; i++)
{
    string label = "line\nquote\"slash\\nul\0🚀" + i;
    var changed = row with { Total = long.MinValue, Cost = 1.25, Active = true, Label = label };
    var result = JsonSerializer.Deserialize<Saved.Row>(JsonSerializer.Serialize(changed));
    var element = JsonSerializer.SerializeToElement(result);
    await Task.Delay(1);
    if (result != changed || result.Label != label) return 1;
    if (element.GetProperty("Label").GetString() != label) return 2;
}
Console.WriteLine(JsonSerializer.Serialize(row));
Console.WriteLine(JsonSerializer.Serialize(JsonSerializer.Deserialize<Empty>("{\"ignored\":1}")));
Console.WriteLine(JsonSerializer.Deserialize<Ref.Row>("null") == null);
return 0;

namespace Live { public record struct Row(int Id, string Label); }
namespace Saved { public readonly record struct Row(int Id, long Total, double Cost, bool Active, string? Label); }
namespace Ref { public record Row(int Id); }
readonly record struct Empty();
"#,
        concat!(
            "2\n{\"Id\":1,\"Label\":\"one\"}\nTrue\n{\"Id\":5,\"Label\":\"changed\"}\ntwo\n",
            "True\nTrue\n2\n{\"Id\":8,\"Total\":0,\"Cost\":0,\"Active\":false,\"Label\":null}\n",
            "{}\nTrue\n",
        ),
    );
}

#[test]
fn record_structs_require_an_object_and_validate_every_occurrence() {
    let source = r#"using System;
using System.Text.Json;
string[] invalid = {
    "null", "[]", "42", "false", "\"text\"", "{",
    "{\"Id\":null}", "{\"Id\":\"2\"}", "{\"Id\":1.0}", "{\"Id\":2147483648}",
    "{\"Id\":false,\"\\u0049d\":1}", "{\"Total\":-9223372036854775809}",
    "{\"Active\":1}", "{\"Name\":[]}", "{\"Ratio\":1e999}"
};
foreach (string wire in invalid)
{
    try { JsonSerializer.Deserialize<Row>(wire); return 1; }
    catch (JsonException) {}
}
try { JsonSerializer.Deserialize<Empty>("null"); return 2; }
catch (JsonException) {}
try { JsonSerializer.SerializeToElement(new Row(1, 0L, true, null, double.Parse("NaN"))); return 3; }
catch (JsonException) {}
Console.WriteLine(JsonSerializer.Deserialize<Row>("{\"Id\":42,\"Name\":null}").Id);
return 0;
record struct Row(int Id, long Total, bool Active, string? Name, double Ratio);
record struct Empty();
"#;
    run_both(source, "42\n");
    run_both(
        &source.replace("record struct", "readonly record struct"),
        "42\n",
    );
}

#[test]
fn unsupported_record_contracts_report_csxx2023() {
    let dir = tempfile::tempdir().unwrap();
    for (target, declaration) in [
        ("Data", "record Data(byte Value);"),
        ("Data", "record Data(uint Value);"),
        ("Data", "record Data(ulong Value);"),
        ("Data", "record Data(float Value);"),
        ("Data[]", "record Data(int Value);"),
        ("Data", "class Data { public int Value { get; init; } }"),
        ("Data", "struct Data { public int Value; }"),
        ("Data", "record struct Data(int Id, byte Value);"),
        ("Data", "record struct Data(uint Value);"),
        ("Data", "readonly record struct Data(ulong Value);"),
        ("Data", "readonly record struct Data(float Value);"),
        ("Data[]", "readonly record struct Data(int Value);"),
    ] {
        let source = format!(
            "using System.Text.Json;\nJsonSerializer.Deserialize<{target}>(\"null\");\n{declaration}"
        );
        fs::write(dir.path().join("Bad.csxx"), &source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("CSXX2023"),
            "{source}: {output:?}"
        );
    }
}
