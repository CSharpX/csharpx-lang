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

#[test]
fn interop_copies_two_byte_elements_without_converting_nan_payloads() {
    let root = tempfile::tempdir().unwrap();
    let source = r#"using System;
using CSharpX;
using System.Runtime.InteropServices;
nint p = Marshal.AllocHGlobal(8);
try {
    var a = new Half[] { (Half)4.0f, BitConverter.UInt16BitsToHalf(0x7c01), (Half)(-0.0f) };
    var b = new BFloat16[4];
    var c = new Half[3];
    var d = new short[] { -4, -3, -2, -1 };
    var u = new ushort[4];
    Marshal.Copy(d, 0, p, 4);
    Marshal.Copy(a, 1, p, 2);
    Marshal.Copy(p, b, 1, 3);
    Marshal.Copy(p, u, 0, 4);
    if (u[0] != 0x7c01 || u[1] != 0x8000 || u[2] != 65534 || u[3] != 65535)
        throw new Exception("incorrect stride or range");
    if (BitConverter.BFloat16ToUInt16Bits(b[1]) != u[0] || BitConverter.BFloat16ToUInt16Bits(b[2]) != u[1])
        throw new Exception("raw bits changed");
    Marshal.Copy(b, 0, p, 4);
    Marshal.Copy(p, c, 0, 3);
    if (BitConverter.HalfToUInt16Bits(c[1]) != 0x7c01 || BitConverter.HalfToUInt16Bits(c[2]) != 0x8000)
        throw new Exception("narrow roundtrip");
    Marshal.Copy(u, 2, p, 2);
    Marshal.Copy(p, d, 2, 2);
    if (d[2] != -2 || d[3] != -1) throw new Exception("signed roundtrip");
    Marshal.Copy(a, a.Length, p, 0);
    bool caught = false;
    try { Marshal.Copy(p, b, 2, 3); } catch (ArgumentOutOfRangeException) { caught = true; }
    if (!caught) throw new Exception("range check");
} finally { Marshal.FreeHGlobal(p); }
Console.WriteLine("ok");"#;
    fs::write(root.path().join("Copy.csxx"), source).unwrap();
    for release in [false, true] {
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root.path())
            .args(["run", "Copy.csxx"])
            .args(release.then_some("--release"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"ok\n");
    }
}

#[test]
fn integer_and_real_conversions_keep_the_half_rounding_boundary() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("Casts.csxx");
    fs::write(&src, r#"using System;
var x = (Half)(-2.75f);
Console.WriteLine((int)x);
Console.WriteLine((byte)x);
Console.WriteLine((uint)x);
Console.WriteLine((long)(Half)65520);
Console.WriteLine((int)(Half)double.NaN);
Console.WriteLine((ulong)(Half)double.PositiveInfinity);
Console.WriteLine((int)(Half)double.NegativeInfinity);
Console.WriteLine((double)(Half)1.0004882812500002);
Console.WriteLine(BitConverter.HalfToUInt16Bits((Half)1.0004882812500002));
Console.WriteLine(BitConverter.HalfToUInt16Bits((Half)1.0014648437499998));
Console.WriteLine(BitConverter.HalfToUInt16Bits((Half)1.5m));
Console.WriteLine((decimal)(Half)1.5f);
Console.WriteLine((char)(Half)'x');
try { var y = checked((byte)x); Console.WriteLine(y); } catch (OverflowException) { Console.WriteLine("checked"); }
Half b = (byte)2;
Half sb = (sbyte)(-4);
Console.WriteLine((int)(b - sb));
if (!float.IsInfinity((float)(Half)1234567890L)) throw new Exception("integer overflow");
if ((int)(Half)1.9999f != 2 || (int)(CSharpX.BFloat16)2.999f != 3)
    throw new Exception("Skipped a precision boundary.");
if ((int)(Half)(CSharpX.BFloat16)(ushort)6 != 6) throw new Exception("Mixed casts");
"#).unwrap();
    for release in [false, true] {
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("run")
            .arg(&src)
            .args(release.then_some("--release"))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
            "-2\n254\n0\n9223372036854775807\n0\n18446744073709551615\n-2147483648\n1.0009765625\n15361\n15361\n15872\n1.5\nx\nchecked\n6\n"
        );
    }
}

#[test]
fn reduced_scalars_format_numerically_and_preserve_hash_equality() {
    let root = tempfile::tempdir().unwrap();
    let source = r#"using System;
using CSharpX;
var x = (BFloat16)1.5f;
if (x.ToString("N2") != "1.50" || $"{x:F3}" != "1.500" || "x=" + x != "x=1.5")
    throw new Exception("Expected decimal output");
for (int i = 0; i < 65536; i++)
{
    var h = BitConverter.UInt16BitsToHalf((ushort)i);
    var b = BitConverter.UInt16BitsToBFloat16((ushort)i);
    int mag = i & 0x7fff;
    if (h.GetHashCode() != (mag == 0 ? 0 : (mag > 0x7c00 ? 0x7c00 : i)) ||
        b.GetHashCode() != (mag == 0 ? 0 : (mag > 0x7f80 ? 0x7f80 : i)))
        throw new Exception("Invalid reduced hash");
    if (!h.Equals(h) || !b.Equals(b)) throw new Exception("NaN equality");
    if (mag < 0x7f80 && BitConverter.BFloat16ToUInt16Bits((BFloat16)float.Parse(b.ToString())) != i)
        throw new Exception($"BF16 round trip failed for {i}");
}
Console.WriteLine(BitConverter.UInt16BitsToHalf(0x2400));
Console.WriteLine(BitConverter.UInt16BitsToHalf(0xa400));
Console.WriteLine(BitConverter.UInt16BitsToBFloat16(0x8000));"#;
    let src = root.path().join("Display.csxx");
    fs::write(&src, source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .arg("run")
        .arg(&src)
        .arg("--release")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        "0.01563\n-0.01563\n-0\n"
    );
}
