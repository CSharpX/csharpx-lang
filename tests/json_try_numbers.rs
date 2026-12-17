//! Native TryGetInt32 and TryGetInt64 out-slot semantics under collection.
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
        assert!(output.status.success(), "{profile:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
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
fn reused_out_slots_survive_await_and_reset_on_every_numeric_failure() {
    run_both(
        r#"using System;
using System.Text.Json;
using System.Threading.Tasks;

var items = JsonElement.Parse("[\"é🚀\",-2147483648,9223372036854775807,9007199254740993,42]");
var invalid = JsonElement.Parse("[9223372036854775808,-9223372036854775809," +
    "18446744073709551616,9999999999999999999999999999999999999999,1.0,-0.0,0.25,1e0,12E+2,-3e-1,0e999]");
if (!items[1].TryGetInt32(out int small)) return 1;
if (!items[2].TryGetInt64(out long large)) return 2;
foreach (var item in invalid.EnumerateArray())
{
    await Task.Delay(1);
    if (small != int.MinValue || large != long.MaxValue) return 3;
    if (item.TryGetInt32(out small) || small != 0) return 4;
    if (item.TryGetInt64(out large) || large != 0L) return 5;
    if (item.TryGetInt32(out _) || item.TryGetInt64(out var _)) return 6;
    if (!items[3].TryGetInt64(out large) || large != 9007199254740993L) return 7;
    if (!items[4].TryGetInt32(out small) || small != 42) return 8;
    if (items[3].TryGetInt32(out small) || small != 0) return 9;
    if (!items[1].TryGetInt32(out small) || !items[2].TryGetInt64(out large)) return 10;
}
Console.WriteLine(small);
Console.WriteLine(large);
return 0;
"#,
        "-2147483648\n9223372036854775807\n",
    );
}

#[test]
fn wrong_kind_throws_before_either_out_slot_is_modified() {
    run_both(
        r#"using System;
using System.Text.Json;

var items = JsonElement.Parse("[\"42\",true,false,null,[],{\"n\":1}]");
int small = -37;
long large = 4294967297L;
int caught = 0;
foreach (var item in items.EnumerateArray())
{
    try { item.TryGetInt32(out small); return 1; }
    catch (JsonException) { caught++; }
    if (small != -37) return 2;
    try { item.TryGetInt64(out large); return 3; }
    catch (JsonException) { caught++; }
    if (large != 4294967297L) return 4;
}
Console.WriteLine(caught);
return 0;
"#,
        "12\n",
    );
}

#[test]
fn typed_output_must_match_the_integer_width() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        include_str!("compatibility/reject/json_try_numbers_type.csxx"),
        r#"using System.Text.Json; JsonElement.Parse("1").TryGetInt64(out int _);"#,
    ] {
        fs::write(dir.path().join("Bad.csxx"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("CSXX2021"),
            "{source}: {output:?}"
        );
    }
}
