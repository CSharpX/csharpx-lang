use std::{fs, process::Command};

fn build(source: &str, expected: &str, views: usize, ordinary: usize) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Sample.csxx"), source).unwrap();
    for (profile, flags) in [("Debug", vec![]), ("Release", vec!["--release"])] {
        for enable in ["0", "1"] {
            let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
                .current_dir(dir.path())
                .env("CSXX_SPLIT_VIEWS", enable)
                .env("CSXX_GC_STRESS", "1")
                .env("CSXX_WORKERS", "1")
                .args(["run", "Sample.csxx"])
                .args(&flags)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert_eq!(result.stdout, expected.as_bytes());
            let ir =
                fs::read_to_string(dir.path().join(format!("obj/{profile}/Sample.ll"))).unwrap();
            let optimized = if enable == "1" { views } else { 0 };
            assert_eq!(ir.matches("call ptr @csxx_split_view(").count(), optimized);
            assert_eq!(
                ir.matches("call ptr @csxx_split(").count(),
                ordinary + views - optimized
            );
            assert_eq!(ir.contains("call i64 @csxx_view_integer("), optimized > 0);
        }
    }
}

#[test]
fn nonescaping_numeric_fields_retain_the_source_across_await() {
    build(
        include_str!("compatibility/match/split_views.csxx"),
        "a🚀b\n19\n42\n-9223372036854775808\n255\n11\nempty\nsyntax\noverflow\nindex\n0\n3\n8\n",
        1,
        2,
    );
}

#[test]
fn writes_and_unrecognized_array_uses_always_materialize() {
    build(
        r#"using System;
var a = "1|2".Split("|");
a[1] = "4";
Console.WriteLine(int.Parse(a[1]));
var b = "2|3".Split("|");
b = "8|9".Split("|");
Console.WriteLine(int.Parse(b[1]));
var c = "4|5".Split("|");
Writer.Change(c);
Console.WriteLine(int.Parse(c[0]));
var d = "42".Split("|");
Console.WriteLine(int.Parse(d[0]));
static class Writer
{
    public static void Change(string[] values) { values[0] = "7"; }
}
"#,
        "4\n9\n7\n42\n",
        1,
        4,
    );
}

#[test]
fn utf8_range_decoder_handles_shared_storage_and_malformed_sequences() {
    build(
        r#"using System;
using System.Text;
using System.Threading.Tasks;
byte[] bytes = [42, 65, 66, 255];
var work = Task.Run(() => Encoding.UTF8.GetString(bytes, 1, 2));
Console.WriteLine(await work);
try { Console.WriteLine(Encoding.UTF8.GetString(bytes)); }
catch (FormatException) { Console.WriteLine("malformed"); }
try { Console.WriteLine(Encoding.UTF8.GetString(bytes, -1, 0)); }
catch (ArgumentOutOfRangeException) { Console.WriteLine("range"); }
"#,
        "AB\nmalformed\nrange\n",
        0,
        0,
    );
}

#[test]
fn split_scratch_grows_without_replacing_retained_strings() {
    build(
        r#"using System;
string retained = "";
ulong sum = 0;
for (int i = 0; i < 100; i++)
{
    string input = i % 2 == 0 ? "first|42" : "🚀|100|2|3|4|5|6|7|8|9|10|11|12|13|14|15|16|17|18";
    var fields = input.Split("|");
    string current = fields[0];
    if (i == 0) retained = current;
    sum += ulong.Parse(fields[1]);
}
Console.WriteLine(retained);
Console.WriteLine(sum);
"#,
        "first\n7100\n",
        1,
        0,
    );
}
