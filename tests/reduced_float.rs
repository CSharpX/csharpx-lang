use std::{fs, process::Command};

#[test]
fn every_binary16_and_bfloat16_pattern_and_ties_to_even() {
    let root = tempfile::tempdir().unwrap();
    let source = r#"using System;
using CSharpX;
var h = new Half[65536];
var b = new BFloat16[65536];
Span<Half> hs = h;
Span<BFloat16> bs = b;
for (int i = 0; i < 65536; i++) {
    hs[i] = BitConverter.UInt16BitsToHalf((ushort)i);
    bs[i] = BitConverter.UInt16BitsToBFloat16((ushort)i);
}
for (int i = 0; i < 65536; i++) {
    if (BitConverter.HalfToUInt16Bits(h[i]) != i || BitConverter.BFloat16ToUInt16Bits(b[i]) != i)
        throw new Exception("storage");
    float hf = (float)h[i];
    float bf = (float)b[i];
    if ((i & 32767) > 31744) {
        if (!float.IsNaN(hf)) throw new Exception("fp16 NaN");
    } else if (BitConverter.HalfToUInt16Bits((Half)hf) != i) throw new Exception("fp16 roundtrip");
    if ((i & 32767) > 32640) {
        if (!float.IsNaN(bf)) throw new Exception("bf16 NaN");
    } else if (BitConverter.BFloat16ToUInt16Bits((BFloat16)bf) != i) throw new Exception("bf16 roundtrip");
}
Half a = (Half)1.5f;
BFloat16 c = (BFloat16)2.5f;
if ((float)(a+a) != 3 || (float)(c*c) != 6.25f || (float)(-a) != -1.5f || (a >= (Half)2.0f)) throw new Exception("arithmetic");
if (sizeof(Half) != 2 || sizeof(BFloat16) != 2) throw new Exception("size");
int index = 4;
h[4] = a;
h[index++] += (Half)0.5f;
if (index != 5 || (float)h[4] != 2.0f || (float)h[4]++ != 2.0f || (float)h[4] != 3.0f)
    throw new Exception("compound update");
if (BitConverter.HalfToUInt16Bits((Half)1.00048828125f) != 0x3c00 ||
    BitConverter.HalfToUInt16Bits((Half)1.00146484375f) != 0x3c02 ||
    BitConverter.HalfToUInt16Bits((Half)65520.0f) != 0x7c00 ||
    BitConverter.BFloat16ToUInt16Bits((BFloat16)1.00390625f) != 0x3f80 ||
    BitConverter.BFloat16ToUInt16Bits((BFloat16)1.01171875f) != 0x3f82)
    throw new Exception("ties to even");
if (!Tag.IsHalf<Half>() || Tag.IsHalf<ushort>() || Tag.IsHalf<BFloat16>())
    throw new Exception("identity");
var cell = new Cell();
cell.fp = a;
cell.bf = c;
unsafe { if (sizeof(Cell) != 6 || (float)cell.fp != 1.5f || (float)cell.bf != 2.5f)
    throw new Exception("layout"); }
Console.WriteLine("ok");
struct Cell {
    public byte tag;
    public Half fp;
    public BFloat16 bf;
}
static class Tag {
    public static bool IsHalf<T>() where T : unmanaged => typeof(T) == typeof(Half);
}"#;
    fs::write(root.path().join("Roundtrip.csxx"), source).unwrap();
    for release in [false, true] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root.path())
            .args(["run", "Roundtrip.csxx"])
            .args(release.then_some("--release"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");
    }
}

#[test]
fn implicit_reinterpretation_and_ambiguous_mixed_precision_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    for expression in [
        "Half x = 1.0f;",
        "Half x = (ushort)1;",
        "ushort x = (Half)1.0f;",
        "float x = (Half)1.0f;",
        "Half x = (BFloat16)1.0f;",
        "var x = (Half)1.0f + (BFloat16)1.0f;",
        "var x = (Half)1.0f; x += 1.0f;",
        "var x = (Half)1.0f; x &= x;",
    ] {
        let src = format!("using System; using CSharpX; {expression}");
        fs::write(root.path().join("Bad.csxx"), src).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{expression}");
        let msg = String::from_utf8_lossy(&output.stderr);
        assert!(
            msg.contains("CSXX2003") || msg.contains("CSXX2007"),
            "{expression}: {msg}"
        );
    }
}
