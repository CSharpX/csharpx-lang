//! Unsigned byte storage and conversions across native calls and task heaps.
use std::{fs, process::Command};

fn profiles(source: &str, expected: &str) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::write(root.join("Program.csxx"), source).unwrap();
    for (profile, release) in [("Debug", false), ("Release", true)] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .args(["run", "Program.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
        let ir = fs::read_to_string(root.join(format!("obj/{profile}/Program.ll"))).unwrap();
        for operation in [
            "getelementptr (i8, ptr null, i32 1)",
            "zext i8",
            "trunc i32",
        ] {
            assert!(ir.contains(operation), "{profile} missing {operation}");
        }
    }
}

#[test]
fn roslyn_byte_program() {
    profiles(
        include_str!("compatibility/match/bytes.csxx"),
        "518\n510 -256 True 127\n255 255 255 255\n255\n1 0 128\n0\n255\n255\nFalse\n0\nTrue\n0\noverflow\nformat\n13\n637\nbyte\nint\n",
    );
}

#[test]
fn file_mode_respects_local_names_and_does_not_load_streams_for_enum_values() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let source = root.join("Program.csxx");
    fs::write(
        &source,
        r#"using System;
using System.IO;
FileMode mode = FileMode.Open;
Console.WriteLine(mode);
Console.WriteLine(FileMode.CreateNew.ToString());
Console.WriteLine((int)System.IO.FileMode.Append);
Console.WriteLine(Local.Sample.Run());
namespace Local {
    public enum FileMode { CreateNew = 42 }
    public static class File {
        public static int Open(FileMode mode) => (int)mode;
    }
    public static class Sample {
        public static int Run() => File.Open(FileMode.CreateNew);
    }
}
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["run", "Program.csxx"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"Open\nCreateNew\n6\n42\n");
    let ir = fs::read_to_string(root.join("obj/Debug/Program.ll")).unwrap();
    assert!(!ir.contains("call ptr @csxx_stream_"));

    fs::write(
        &source,
        "using System.IO; File.Open(\"new\", FileMode.CreateNew); enum FileMode { CreateNew = 1 }",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["check", "Program.csxx"])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success()
            && error.contains("cannot convert 'FileMode' to 'System.IO.FileMode'"),
        "{error}"
    );
}

#[test]
fn each_element_occupies_one_byte_even_for_out_parameters() {
    profiles(
        r#"using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.Json;
using System.Threading.Tasks;

var data = new byte[256];
for (int i = 0; i < data.Length; i++) data[i] = (byte)i;
Console.WriteLine(data.Select(x => x + x).Sum());
Console.WriteLine(data.OrderBy(x => x).First());
Console.WriteLine(data.Max());
Console.WriteLine(byte.TryParse("238", out data[1]));
Console.WriteLine($"{data[0]} {data[1]} {data[2]} {data[3]} {data[4]}");
Console.WriteLine(byte.TryParse(null, out data[2]));
Console.WriteLine($"{data[1]} {data[2]} {data[3]}");
try { byte.Parse(null); }
catch (ArgumentNullException error) { Console.WriteLine("null"); }
Console.WriteLine(byte.MaxValue.ToString() + System.Byte.MinValue.ToString());
int n = 256;
var list = new List<byte>();
list.Add((byte)n);
list[0]--;
Console.WriteLine(list[0]);
var rows = new Row[1];
rows[0].Value = Work.Echo(data[list[0]]);
rows[0].Value += 2;
Console.WriteLine(rows[0].Value);
Console.WriteLine(JsonDocument.Parse("[17,42]").RootElement[rows[0].Value].GetInt32());
Console.WriteLine((byte)Flag.High);
Console.WriteLine((Flag)list[0]);
var read = Task.Run(() => data[1]);
Console.WriteLine(await read);

enum Flag { High = byte.MaxValue }
struct Row { public byte Value; }
static class Work { public static T Echo<T>(T value) => value; }
"#,
        "65280\n0\n255\nTrue\n0 238 2 3 4\nFalse\n238 0 3\nnull\n2550\n255\n1\n42\n255\nHigh\n238\n",
    );
}

#[test]
fn reject_out_of_range_values_and_implicit_narrowing() {
    let directory = tempfile::tempdir().unwrap();
    for (source, reason) in [
        (
            include_str!("compatibility/reject/byte_range.csxx"),
            "CSXX2009",
        ),
        (
            include_str!("compatibility/reject/byte_narrow.csxx"),
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/byte_ambiguous.csxx"),
            "CSXX2008",
        ),
        ("byte[] data = [0, -1];", "CSXX2009"),
        ("byte data = (byte)-1;", "overflows 'byte'"),
        ("byte data = (byte)256L;", "overflows 'byte'"),
        ("byte data = 1L;", "CSXX2003"),
        ("byte data = true;", "CSXX2003"),
        ("byte.TryParse(\"1\", out int n);", "CSXX2021"),
        ("int n = 1; byte b = 2; b += n;", "CSXX2003"),
        ("byte b = 255; byte n = b + 1;", "CSXX2003"),
    ] {
        fs::write(directory.path().join("Program.csxx"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(directory.path())
            .args(["check", "Program.csxx"])
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && error.contains(reason) && !error.contains("panicked"),
            "{source}: {error}"
        );
    }
}
