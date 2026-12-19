//! UTF-8 fields use the original storage even during GC and worker transfers.
use serde_json::Value;
use std::{fs, process::Command};

fn run(source: &str, expected: &str, release: bool) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profile.json");
    fs::write(dir.path().join("Sample.csxx"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_GC_PROFILE", &path)
        .env("CSXX_WORKERS", "2")
        .args(["run", "Sample.csxx"])
        .args(release.then_some("--release"))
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
    let profile: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    profile["totals"].clone()
}

#[test]
fn native_fields_and_text_ranges_match_the_oracle() {
    let fixtures: Value = serde_json::from_str(include_str!("compatibility/cases.json")).unwrap();
    for (key, program) in [
        (
            "utf8_span_parse",
            include_str!("compatibility/match/utf8_span_parse.csxx"),
        ),
        (
            "text_ranges",
            include_str!("compatibility/match/text_ranges.csxx"),
        ),
    ] {
        for release in [false, true] {
            run(
                program,
                fixtures["match"][key]["stdout"].as_str().unwrap(),
                release,
            );
        }
    }
}

#[test]
fn no_per_field_allocation_for_prefix_or_substring() {
    let source = r#"using System;
using System.Buffers.Text;
byte[] buffer = [52, 50, 44];
ReadOnlySpan<byte> row = buffer;
string text = "🚀42!";
int sum = 0;
for (int i = 0; i < COUNT; i++) {
    if (!Utf8Parser.TryParse(row, out int value, out int used)) return 1;
    if (row.IndexOf((byte)44) != used) return 2;
    sum += value + int.Parse(text.Substring(2, 2)) + int.Parse(row.Slice(0, used));
}
if (sum != COUNT * 126) return 3;
Console.WriteLine(sum / COUNT);
return 0;
"#;
    let once = run(&source.replace("COUNT", "1"), "126\n", true);
    let repeated = run(&source.replace("COUNT", "10000"), "126\n", true);
    for name in ["alloc_count", "allocated_bytes"] {
        assert_eq!(
            once[name].as_u64().unwrap(),
            repeated[name].as_u64().unwrap()
        );
    }
}

#[test]
fn workers_parse_live_storage_and_check_delimiters() {
    let source = r#"using System;
using System.Buffers.Text;
using System.Threading.Tasks;
byte[] bytes = [49,50,51,52,53,54,55,56,44,0];
var work = Task.Run(() => Reader.Read(bytes));
Console.WriteLine(await work);
Console.WriteLine(Reader.First(bytes));
static class Reader {
    public static int First(byte[] bytes) => int.Parse(bytes.AsSpan(0, 8));
    public static int Read(byte[] bytes) {
        ReadOnlySpan<byte> data = bytes;
        int comma = data.IndexOf((byte)44);
        byte[] expected = [44,0];
        if (!data.Slice(comma).SequenceEqual(expected.AsSpan())) return -1;
        if (!Utf8Parser.TryParse(data, out int value, out int used) || used != comma) return -2;
        bytes[0] = 50;
        if (int.Parse(data.Slice(0,comma)) != 22345678) return -3;
        return value;
    }
}
"#;
    for release in [false, true] {
        run(source, "12345678\n22345678\n", release);
    }
}

#[test]
fn typed_integer_parsers_reject_incompatible_storage() {
    for expr in [
        "int.Parse(data)",
        "float.Parse(data)",
        "Utf8Parser.TryParse(data, out int x, out int n)",
        "data.SequenceEqual(data)",
    ] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Bad.csxx"), format!("using System; using System.Buffers.Text; Span<int> data = stackalloc int[1]; Console.WriteLine({expr});")).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert!(
            !output.status.success() && String::from_utf8_lossy(&output.stderr).contains("CSXX"),
            "{expr} {output:?}"
        );
    }
}
