//! Exercise conversions on live values so the constant folder cannot mask
//! LLVM signedness, floating-point poison or a missing exception edge.
use std::{fs, process::Command};

const PROGRAM: &str = r#"using System;
int minus = -1;
uint high = 4294967295u;
ulong all = 18446744073709551615UL;
byte last = 255;
Console.WriteLine(checked((long)high));
Console.WriteLine(checked((ulong)high));
Console.WriteLine(checked((ulong)last));
Console.WriteLine(unchecked((ulong)minus));
Console.WriteLine(unchecked((int)high));
Console.WriteLine(unchecked((long)all));
Console.WriteLine(unchecked((byte)high));
try { Console.WriteLine(Edges.Narrow(high)); }
catch (OverflowException) { Console.WriteLine("byte"); }
try { Console.WriteLine(checked((ulong)minus)); }
catch (OverflowException) { Console.WriteLine("negative"); }
try { Console.WriteLine(checked((long)all)); }
catch (OverflowException) { Console.WriteLine("signed"); }

double min = -2147483648.75;
double nan = double.Parse("NaN");
float pos = float.Parse("Infinity");
float neg = float.Parse("-Infinity");
double boundary = 18446744073709551616.0;
Console.WriteLine(checked((int)min));
Console.WriteLine(unchecked((long)nan));
Console.WriteLine(unchecked((uint)pos));
Console.WriteLine(unchecked((int)neg));
Console.WriteLine(unchecked((ulong)boundary));
Console.WriteLine(unchecked((byte)pos));
try { Console.WriteLine(Edges.Signed(nan)); }
catch (OverflowException) { Console.WriteLine("nan"); }
try { Console.WriteLine(checked((ulong)neg)); }
catch (OverflowException) { Console.WriteLine("infinite"); }

Console.WriteLine(minus.ToString("X12"));
Console.WriteLine(minus.ToString("D3"));
Console.WriteLine(((long)minus).ToString("x2"));
Console.WriteLine(last.ToString("d4"));
try { Console.WriteLine(Edges.Format(all, "Q")); }
catch (FormatException) { Console.WriteLine("format"); }
uint[] words = [1u, 2u, 3u];
Console.WriteLine(uint.TryParse("4294967295", out words[1]));
Console.WriteLine(words[1]);
Console.WriteLine(uint.TryParse("4294967296", out words[1]));
Console.WriteLine($"{words[0]} {words[1]} {words[2]}");
Console.WriteLine(ulong.TryParse("18446744073709551616", out ulong failed));
Console.WriteLine(failed);

static class Edges {
    public static byte Narrow(uint value) => checked((byte)value);
    public static long Signed(double value) => checked((long)value);
    public static string Format(ulong value, string format) => value.ToString(format);
}
"#;

#[test]
fn native_integer_casts_and_formatting_at_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Edges.csxx"), PROGRAM).unwrap();
    let expected = concat!(
        "4294967295\n4294967295\n255\n18446744073709551615\n-1\n-1\n255\n",
        "byte\nnegative\nsigned\n",
        "-2147483648\n0\n4294967295\n-2147483648\n18446744073709551615\n255\nnan\ninfinite\n",
        "0000FFFFFFFF\n-001\nffffffffffffffff\n0255\nformat\n",
        "True\n4294967295\nFalse\n1 0 3\nFalse\n0\n"
    );
    for mode in [None, Some("--release")] {
        let run = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .env("CSXX_GC_STRESS", "1")
            .args(["run", "Edges.csxx"])
            .args(mode)
            .output()
            .unwrap();
        assert!(
            run.status.success() && run.stderr.is_empty(),
            "{mode:?} {run:?}"
        );
        assert_eq!(String::from_utf8_lossy(&run.stdout), expected, "{mode:?}");
    }
}

#[test]
fn inverse_hyperbolic_functions_preserve_domain_endpoints_and_signed_zero() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Hyperbolic.csxx"),
        include_str!("compatibility/match/inverse_hyperbolic.csxx"),
    )
    .unwrap();
    for mode in [None, Some("--release")] {
        let run = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Hyperbolic.csxx"])
            .args(mode)
            .output()
            .unwrap();
        assert!(run.status.success(), "{mode:?} {run:?}");
        assert_eq!(String::from_utf8_lossy(&run.stdout), "True\n".repeat(13));
    }
}

#[test]
fn unsigned_arguments_and_results_preserve_high_bits_through_c() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Probe.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <ItemGroup><NativeCompile Include="probe.c" /></ItemGroup>
</Project>"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("probe.c"),
        r#"#include <stdint.h>
uint64_t JoinBits(uint32_t high, uint32_t low) {
    return (uint64_t)high << 32 | low;
}
uint32_t HighBits(uint64_t bits) {
    return (uint32_t)(bits >> 32);
}
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.Runtime.InteropServices;
uint high = uint.MaxValue;
ulong pair = Native.JoinBits(high, 1u);
Console.WriteLine(pair.ToString("X16"));
Console.WriteLine(Native.HighBits(pair));
unsafe
{
    uint* p = &high;
    ulong* q = &pair;
    *p >>= 31;
    *q >>= 63;
}
Console.WriteLine($"{high} {pair}");

static class Native
{
    [DllImport("__Internal")]
    public static extern ulong JoinBits(uint high, uint low);
    [DllImport("__Internal")]
    public static extern uint HighBits(ulong bits);
}
"#,
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .arg("run")
            .args(profile)
            .output()
            .unwrap();
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(output.stdout, b"FFFFFFFF00000001\n4294967295\n1 1\n");
    }
}
