//! Enum identity and representation must agree across storage, overloads,
//! worker boundaries and generic specialization.
use std::{fs, process::Command};

fn profiles(source: &str, expected: &str) {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("Program.csxx"), source).unwrap();
    for release in [false, true] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(directory.path())
            .args(["run", "Program.csxx"])
            .args(release.then_some("--release"))
            .env("CSXX_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    }
}

#[test]
fn shared_enum_program() {
    profiles(
        include_str!("compatibility/match/enums.csxx"),
        "Ok 0\naccepted\nerror\nok\nWaiting\nRead, Write\nTrue\n2\nAll\n32\n4294967296\nTrue\n-9223372036854775808\n",
    );
}

#[test]
fn nominal_values_cross_namespaces_structs_generics_and_switches() {
    profiles(
        r#"using System;
using Examples;

var rows = new Row[2,1];
rows[1,0].Status = Examples.Status.Ready;
var status = rows[1,0].Status;
Console.WriteLine(rows[0,0].Status);
Console.WriteLine(status is Status.Ready);
switch (status) {
    case Status.Ready:
        Console.WriteLine(Work.Describe(status));
        break;
    default: Console.WriteLine("other"); break;
}
Console.WriteLine(Work.Describe((int)status));
Console.WriteLine(Work.Echo<Status>(status));
Console.WriteLine(status++ == Status.Ready);
Console.WriteLine(status - Status.Ready);
Console.WriteLine((Status)42);
Console.WriteLine((long)Work.FromLong(4294967297L));
Console.WriteLine(default(Status));

namespace Examples {
    public struct Row { public Status Status; }
    public enum Status { Unknown, Ready = 5, Done }
    public static class Work {
        public static string Describe(Status value) => "status " + value;
        public static string Describe(int value) => "int " + value;
        public static T Echo<T>(T value) => value;
        public static Status FromLong(long n) => (Status)n;
    }
}"#,
        "Unknown\nTrue\nstatus Ready\nint 5\nReady\nTrue\n1\n42\n1\nUnknown\n",
    );
}

#[test]
fn aliases_flags_and_unknown_values_format_without_boxing() {
    profiles(
        r#"using System;
Console.WriteLine(Bits.Four == Bits.Alias);
Console.WriteLine(Bits.Four.HasFlag(0));
Console.WriteLine(EmptyBits.Zero);
Console.WriteLine(EmptyBits.Pair);
Console.WriteLine(default(Bits));
Console.WriteLine(default(Empty));
var mask = Bits.High | Bits.Four | Bits.One;
for (int i = 0; i < 6; i++) {
    string text = mask.ToString();
    if (i == 5) Console.WriteLine(text);
}
Console.WriteLine(mask | (Bits)8);
Console.WriteLine((long)mask);
Console.WriteLine(mask.HasFlag(Bits.High | Bits.One));
Console.WriteLine(mask.HasFlag(Bits.Two));
enum Empty {}
[System.Flags]
enum EmptyBits { Zero = +0, Read, Write, Pair = Read | Write }
[Flags] enum Bits : long { High = 1L << 33, One = 1, Two = 2, Four = 4, Alias = 4 }
"#,
        "True\nTrue\nZero\nPair\n0\n0\nOne, Four, High\n8589934605\n8589934597\nTrue\nFalse\n",
    );
}

#[test]
fn enum_worker_payload_preserves_top_bits_and_nominal_type() {
    profiles(
        r#"using System;
using System.Threading.Tasks;
Console.WriteLine(await Work.Get(Wide.High));
Console.WriteLine(await Work.Other(Kind.Error));
enum Wide : long { High = 1L << 56 }
enum Kind { Error = -1 }
static class Work {
    public static async Task<Wide> Get(Wide value) { await Task.Delay(1); return value; }
    public static async Task<Kind> Other(Kind value) => value;
}
"#,
        "High\nError\n",
    );
}

#[test]
fn captured_masks_selectors_and_signed_enum_ordering() {
    profiles(
        r#"using System;
using System.Linq;
var values = new Access[] { Access.Write, Access.Read, Access.None };
Access filter = Access.Write;
var matches = values.Select(x => x.HasFlag(filter));
filter = Access.Read;
foreach (bool selected in matches) Console.WriteLine(selected);
foreach (var item in values.OrderBy(x => x)) Console.WriteLine(item);
Console.WriteLine(values.Select(x => x - Access.None).Sum());
Console.WriteLine(values.Select(x => x + 1).First());
Console.WriteLine(values.Min());
Console.WriteLine(values.Max());
[Flags] enum Access : long { None = 0, Read = -1, Write = 1L << 32 }
"#,
        "False\nTrue\nFalse\nRead\nNone\nWrite\n4294967295\n4294967297\nRead\nWrite\n",
    );
}

#[test]
fn malformed_members_and_unsafe_conversions_are_rejected() {
    let directory = tempfile::tempdir().unwrap();
    for (source, reason) in [
        ("enum E : char { X }", "underlying types"),
        ("enum E : sbyte { X = 127, Y }", "overflows sbyte"),
        ("enum E : byte { X = -1 }", "cannot convert"),
        (
            "enum E { X } class P { public static void Bad(E? kind = 2) {} }",
            "cannot implicitly convert",
        ),
        (
            "enum E { X } class P { public const E? Bad = null; }",
            "cannot be declared const",
        ),
        ("enum E : ushort { X = 65536 }", "cannot convert"),
        ("enum E : uint { X = 4294967295U, Y }", "overflows uint"),
        (
            "enum E : ulong { X = 18446744073709551615UL, Y }",
            "overflows ulong",
        ),
        (
            "var x = C.Hidden.X; class C { enum Hidden { X } }",
            "CSXX2017",
        ),
        (
            "class C { public enum D { X } public int D; }",
            "conflicts with a nested type",
        ),
        ("enum E { X, X }", "conflicting enum member"),
        ("enum E { X = Y, Y = X }", "cyclic enum constant"),
        ("enum E { X = 2147483647, Y }", "overflows int"),
        (
            "enum E : long { X = 9223372036854775807L, Y }",
            "overflows long",
        ),
        ("enum E { X = 1 / 0 }", "division by constant zero"),
        ("enum E { X = Run() }", "integral constant"),
        ("enum E { X = 1L }", "cannot convert"),
        ("enum E { X = F }", "unknown enum constant"),
        ("enum E { X } class E {}", "conflicting type"),
        ("var x = E.Y; enum E { X }", "has no member"),
        ("E x = 1; enum E { X }", "cannot convert"),
        ("int x = E.X; enum E { X }", "cannot convert"),
        ("E x = F.X; enum E { X } enum F { X }", "cannot convert"),
        (
            "var x = E.X == F.X; enum E { X } enum F { X }",
            "cannot convert",
        ),
        ("var x = E.X * 2; enum E { X }", "cannot apply"),
        ("var x = (E)4294967296L; enum E { X }", "overflows"),
        ("var x = (E)false; enum E { X }", "casts support"),
        ("E.X = E.X; enum E { X }", "error CSXX"),
        ("E.X.ToString<int>(); enum E { X }", "error CSXX"),
        ("E x = 0; x.HasFlag(3); enum E { X }", "cannot convert"),
        (
            "E x = 0; E y = 0; var z = x is (E)y; enum E { X }",
            "error CSXX",
        ),
    ] {
        fs::write(directory.path().join("Program.csxx"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(directory.path())
            .args(["check", "Program.csxx"])
            .output()
            .unwrap();
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && message.contains(reason) && !message.contains("panicked"),
            "{source}: {message}"
        );
    }
}

#[test]
fn narrow_flags_unsigned_extremes_and_nested_static_imports() {
    profiles(
        r#"using System;
using Lib;
using static Lib.torch;
using static Lib.torch.ScalarType;
ScalarType kind = Float16;
unsafe { Console.WriteLine(sizeof(ScalarType)); }
Console.WriteLine(Describe(kind));
Console.WriteLine(torch.ScalarType.BFloat16.ToString());
Console.WriteLine(Float32.ToString());
Console.WriteLine((int)ScalarType.Negative);
Console.WriteLine((ScalarType)(-42));
Console.WriteLine((int)(kind - ScalarType.Negative));
var v = Small.High | Small.Low;
Console.WriteLine(v);
Console.WriteLine((Small)254);
Console.WriteLine((int)v);
unsafe { Console.WriteLine(sizeof(Small)); }
unsafe { Console.WriteLine(sizeof(U16) + sizeof(I16) + sizeof(U32) + sizeof(U64)); }
Console.WriteLine((U16)65000);
Console.WriteLine((I16)(-12345));
var a = U32.High;
Console.WriteLine(a > U32.One);
Console.WriteLine((long)a);
Console.WriteLine((U32)4294967295U);
var b = U64.Top;
Console.WriteLine(b > U64.High);
Console.WriteLine(U64.Top > U64.High);
Console.WriteLine((ulong)b);
Console.WriteLine((U64)18446744073709551614UL);
Console.WriteLine(U64.Next);
[Flags] enum Small : byte { Low = 1, High = 128 }
enum U16 : ushort { Top = 65535 }
enum I16 : short { Bottom = -32768 }
enum U32 : uint { One = 1, High = 0x80000000U }
enum U64 : ulong { Mid = 9223372036854775807UL, Next, High = 9223372036854775809UL, Top = 18446744073709551615UL }
namespace Lib {
    public static partial class torch {
        public enum ScalarType : sbyte { Negative = -1, Float16 = 5, Float32, BFloat16 = 15 }
    }
    public static partial class torch {
        public static string Describe(ScalarType kind) => kind.ToString();
    }
}"#,
        "1\nFloat16\nBFloat16\nFloat32\n-1\n-42\n6\nLow, High\n254\n129\n1\n16\n65000\n-12345\nTrue\n2147483648\n4294967295\nTrue\nTrue\n18446744073709551615\n18446744073709551614\nNext\n",
    );
}

#[test]
fn optional_nullable_enum_arguments_match_roslyn() {
    profiles(
        r#"using System;
using static torch;
Console.WriteLine(Describe());
Console.WriteLine(Describe(n:null, dtype: ScalarType.BFloat16));
Console.WriteLine(Describe(ScalarType.Float16, 1));
Console.WriteLine(Describe(default, 0));
Console.WriteLine(Describe(0));
static class torch {
    public enum ScalarType : sbyte { Byte, Float16 = 5, Float32, BFloat16 = 15 }
    public static string Describe(ScalarType? dtype = null, int? n = 5) {
        ScalarType? compare = ScalarType.BFloat16;
        return (dtype ?? ScalarType.Float32).ToString() + ":" + (n ?? -1) + ":" + dtype.Equals(compare) + ":" + dtype.GetHashCode();
    }
}
"#,
        "Float32:5:False:0\nBFloat16:-1:True:15\nFloat16:1:False:5\nFloat32:0:False:0\nByte:5:False:0\n",
    );
}
