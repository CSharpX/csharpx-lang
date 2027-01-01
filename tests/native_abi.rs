//! These tests run both host compilers, the C probe and the linked program.
//! Cross-linking alone must not pass the layout or calling convention checks.
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
    cmd.current_dir(dir).args(args);
    cmd
}

fn stdout(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .replace("\r\n", "\n")
}

fn example() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("CSharpX C ABI ")
        .tempdir()
        .unwrap();
    for file in ["AbiProbe.csxxproj", "Program.csxx", "probe.c"] {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/AbiProbe");
        fs::copy(root.join(file), dir.path().join(file)).unwrap();
    }
    dir
}

#[test]
fn generated_header_and_independent_c_record_match_the_host() {
    let dir = example();
    let root = dir.path();
    let header = stdout(
        command(root, &["emit-header"])
            .env("CSXX_CLANG", root.join("missing-clang"))
            .output()
            .unwrap(),
    );
    for prototype in [
        "void SetSequence(uint32_t);",
        "uint32_t GetSequence(void);",
        "int64_t SignedValue(int32_t);",
        "uint64_t UnsignedValue(uint64_t);",
        "float Half(float);",
        "double Mixed(int32_t, uint32_t, int64_t, uint64_t, float, double, int32_t, uint32_t, int64_t, uint64_t);",
    ] {
        assert!(header.contains(prototype), "{header}");
    }
    let output = stdout(
        command(root, &["abi", "--struct", "Packet"])
            .output()
            .unwrap(),
    );
    let report: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(report["name"], "Packet");
    assert_eq!(report["size"], 32);
    assert_eq!(report["alignment"], 8);
    assert!(!root.join("bin").exists() && !root.join("obj").exists());
    // probe.c independently declares struct Packet and computes each metric
    // in C. Verify both the LLVM comparison and the actual native call ABI.
    let mut row = vec![report["size"].to_string(), report["alignment"].to_string()];
    for field in report["fields"].as_array().unwrap() {
        row.push(field["offset"].to_string());
    }
    for (profile, args) in [
        ("Debug", &["run"][..]),
        ("Release", &["run", "--release"][..]),
    ] {
        assert_eq!(
            stdout(command(root, args).output().unwrap()),
            "ABI calls passed\n"
        );
        let path = root.join("obj").join(profile);
        assert_eq!(fs::read_to_string(path.join("AbiProbe.h")).unwrap(), header);
        let ir = fs::read_to_string(path.join("AbiProbe.ll")).unwrap();
        assert!(ir.contains("%\"struct.Packet\" = type { i8, i32, double, float, i32, i64 }"));
        let bin = root
            .join("bin")
            .join(profile)
            .join(format!("AbiProbe{}", std::env::consts::EXE_SUFFIX));
        assert_eq!(
            stdout(Command::new(bin).arg("--layout").output().unwrap()),
            row.join(" ") + "\n"
        );
    }
}

#[test]
fn isolated_probe_uses_primitive_types_only_and_checks_padding() {
    let dir = example();
    let root = dir.path();
    fs::write(
        root.join("probe.c"),
        "#error do not compile NativeCompile files for ABI checks\n",
    )
    .unwrap();
    // C/LLVM never see CSharpX source identifiers, even when they coincide
    // with a C keyword or macro. The user's entry point must not be run.
    fs::write(
        root.join("Program.csxx"),
        r#"using System;
Console.WriteLine("This must not run");
return 21;
namespace Wire {
    public struct Padded { public byte @short; public long SIZE_MAX; public byte End; }
    public struct Tiny { public byte Only; }
}"#,
    )
    .unwrap();
    let probe = |name| {
        let text = stdout(command(root, &["abi", "--struct", name]).output().unwrap());
        serde_json::from_str::<Value>(&text).unwrap()
    };
    assert_eq!(
        probe("Wire.Padded"),
        json!({
            "name":"Wire.Padded", "size":24, "alignment":8,
            "fields":[{"name":"short","type":"byte","offset":0},
                      {"name":"SIZE_MAX","type":"long","offset":8},
                      {"name":"End","type":"byte","offset":16}]
        })
    );
    assert_eq!(probe("Wire.Tiny")["size"], 1);
    assert!(!root.join("bin").exists() && !root.join("obj").exists());
}

#[test]
fn c_keywords_cannot_be_emitted_as_import_names() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Bad.csxx"),
        r#"using System.Runtime.InteropServices;
static class Native {
    [DllImport("__Internal")]
    public static extern int @return();
}"#,
    )
    .unwrap();
    for action in ["check", "emit-header"] {
        let output = command(root, &[action, "Bad.csxx"]).output().unwrap();
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && output.stdout.is_empty(),
            "{output:?}"
        );
        assert!(
            message.contains("CSXX2011") && message.contains("'return'"),
            "{message}"
        );
    }
}

#[test]
fn invalid_probes_fail_without_clang_or_user_code() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Types.csxx"),
        r#"
struct Empty {}
struct Data { public uint Key; }
struct Nested { public Data Value; }
struct Flag { public bool Enabled; }
struct Managed { public byte[] Bytes; }
struct Generic<T> { public T Field; }
class ObjectRecord { public int Key; }
"#,
    )
    .unwrap();
    for name in [
        "Missing",
        "Empty",
        "Nested",
        "Flag",
        "Managed",
        "Generic",
        "ObjectRecord",
        "Data; #include <unexpected.h>",
        "Data\n#error wrong",
        "Data -o wrong",
        "Data\"",
    ] {
        let output = command(root, &["abi", "Types.csxx", "--struct", name])
            .env("CSXX_CLANG", root.join("missing-clang"))
            .output()
            .unwrap();
        assert!(
            !output.status.success() && output.stdout.is_empty(),
            "{name}: {output:?}"
        );
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(
            message.contains("error CSXX2011:") && !message.contains("CSXX_CLANG"),
            "{name}: {message}"
        );
    }
    assert!(!root.join("bin").exists() && !root.join("obj").exists());
}

#[test]
fn mismatched_c_signature_fails_before_link_and_preserves_last_build() {
    let dir = example();
    let root = dir.path();
    let app = root
        .join("bin/Release")
        .join(format!("AbiProbe{}", std::env::consts::EXE_SUFFIX));
    let build = || command(root, &["build", "--release"]).output().unwrap();
    stdout(build());
    let before = fs::read(&app).unwrap();
    let header = root.join("obj/Release/AbiProbe.h");
    let original = fs::read(&header).unwrap();
    let source = root.join("probe.c");
    let c = fs::read_to_string(&source).unwrap();
    for (old, new) in [
        ("uint32_t GetSequence(void)", "int32_t GetSequence(void)"),
        ("float Half(float value)", "float Half(double value)"),
        (
            "void SetSequence(uint32_t value)",
            "void SetSequence(uint64_t value)",
        ),
    ] {
        fs::write(&source, c.replace(old, new)).unwrap();
        let output = build();
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success()
                && message.contains("conflicting types")
                && message.contains("csxx.h"),
            "{new}: {message}"
        );
        assert_eq!(fs::read(&app).unwrap(), before);
        assert_eq!(fs::read(&header).unwrap(), original);
    }
}

#[test]
fn nested_enum_abi_preserves_storage_width_and_signed_extension() {
    let dir = example();
    let root = dir.path();
    fs::write(
        root.join("Program.csxx"),
        r#"using System;
using System.Runtime.InteropServices;
using static DTypes;
Console.WriteLine((int)Native.Convert(ScalarType.Neg, Tag.High));
Console.WriteLine((uint)Native.Code(Id.Large, Key.Top));
Console.WriteLine((long)Native.Sign(Signed.Negative));
public static class DTypes {
    public enum ScalarType : sbyte { Neg = -127 }
    public enum Tag : byte { High = 251 }
    public enum Id : ushort { Large = 65533 }
    public enum Key : ulong { Top = 18446744073709551615UL }
    public enum Signed : short { Negative = -30000 }
    public enum StatusCode : uint { Large = 4294967295U }
}
public struct Entry {
    public ScalarType Kind;
    public Tag Byte;
    public Id Column;
    public StatusCode Value;
    public Key Bits;
}
static class Native {
    [DllImport("__Internal")] public static extern ScalarType Convert(ScalarType k, Tag t);
    [DllImport("__Internal")] public static extern StatusCode Code(Id i, Key k);
    [DllImport("__Internal")] public static extern Signed Sign(Signed value);
}"#,
    )
    .unwrap();
    fs::write(
        root.join("probe.c"),
        r#"#include <csxx.h>
int8_t Convert(int8_t k, uint8_t t) { return k == -127 && t == 251 ? -119 : 0; }
uint32_t Code(uint16_t i, uint64_t k) { return i == 65533 && k == UINT64_MAX ? UINT32_MAX : 0; }
int16_t Sign(int16_t s) { return s == -30000 ? -32767 : 0; }
"#,
    )
    .unwrap();
    let layout = stdout(
        command(root, &["abi", "--struct", "Entry"])
            .output()
            .unwrap(),
    );
    let report: Value = serde_json::from_str(&layout).unwrap();
    assert_eq!(report["size"], 16);
    for (i, offset) in [0, 1, 2, 4, 8].iter().enumerate() {
        assert_eq!(report["fields"][i]["offset"], *offset);
    }
    let header = stdout(command(root, &["emit-header"]).output().unwrap());
    assert!(
        header.contains("int8_t Convert(int8_t, uint8_t);"),
        "{header}"
    );
    assert!(
        header.contains("uint32_t Code(uint16_t, uint64_t);"),
        "{header}"
    );
    assert!(header.contains("int16_t Sign(int16_t);"), "{header}");
    for args in [&["run"][..], &["run", "--release"][..]] {
        assert_eq!(
            stdout(command(root, args).output().unwrap()),
            "-119\n4294967295\n-32767\n"
        );
    }
}
