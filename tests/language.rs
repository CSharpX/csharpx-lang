//! End-to-end checks from real source files through the host's LLVM toolchain.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn invoke(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_csxx"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn project(sources: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Test.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"/>"#,
    )
    .unwrap();
    for (index, source) in sources.iter().enumerate() {
        fs::write(dir.path().join(format!("File{index}.csxx")), source).unwrap();
    }
    dir
}

fn verify(sources: &[&str], stdout: &str, code: i32) {
    let dir = project(sources);
    for args in [&["run"][..], &["run", "--release"]] {
        let result = invoke(dir.path(), args);
        assert_eq!(result.status.code(), Some(code), "{args:?}: {result:?}");
        assert_eq!(result.stdout, stdout.as_bytes(), "{args:?}: {result:?}");
    }
}

#[test]
fn forward_calls_recursion_and_entry_status() {
    verify(
        &[
            r#"using System;
        class Program {
            static int Main() {
                Console.WriteLine(MathX.Factorial(13));
                Console.WriteLine(MathX.Positive(-1));
                return 42;
            }
        }"#,
            r#"static class MathX {
            public static bool Positive(long x) => x > 0;
            internal static long Factorial(int n) {
                if (n <= 1) return 1;
                return n * Factorial(n - 1);
            }
        }"#,
        ],
        "6227020800\nFalse\n",
        42,
    );
}

#[test]
fn control_flow_order_short_circuit_and_strings() {
    verify(
        &[r#"using System;
        int x = 1;
        Console.WriteLine(x++ + ++x);
        Console.WriteLine(x == 3 && (false || ++x == 4));
        Console.WriteLine(x != 4 && ++x == 5);
        Console.WriteLine(true || x / 0 == 0);
        Console.WriteLine(x);
        int sum = 0;
        for (var i = 0; i < 5; ++i) {
            if (i == 2) continue;
            int j = 0;
            while (true) {
                if (++j > 2) break;
                sum += i;
            }
        }
        Console.WriteLine(sum);
        Console.WriteLine("✓ 100% \"LLVM\"");
        Console.WriteLine();
        return 0;"#],
        "4\nTrue\nFalse\nTrue\n4\n16\n✓ 100% \"LLVM\"\n\n",
        0,
    );
}

#[test]
fn integer_widths_wrapping_and_grouping() {
    verify(
        &[r#"using System;
        var max = 2_147_483_647;
        max++;
        Console.WriteLine(max);
        long min = -0x8000_0000_0000_0000L;
        int shift = -1;
        Console.WriteLine(min >>> shift);
        Console.WriteLine(max >> 32);
        Console.WriteLine(-0x8000_0000);
        Console.WriteLine(-(2147483648) >> 32);
        Console.WriteLine(-2147483648u >> 32);
        Console.WriteLine(1 << 32);
        Console.WriteLine(-9223372036854775808 % -1);
        int Δx = 2;
        Console.WriteLine((Δx) + 3 * 4);
        Console.WriteLine((Δx) * 3 + 4);
        Console.WriteLine(0b11 | 4);"#],
        "-2147483648\n1\n-2147483648\n-2147483648\n-1\n-1\n1\n0\n14\n10\n7\n",
        0,
    );
}

#[test]
fn runtime_division_faults_are_controlled_in_both_profiles() {
    for (source, message) in [
        ("int d = 0; return 12 / d;", "division by zero"),
        (
            "int n = -2147483648; return n % -1;",
            "integer division overflow",
        ),
        (
            "long n = -9223372036854775808L; n /= -1;",
            "integer division overflow",
        ),
    ] {
        let dir = project(&[source]);
        for args in [&["run"][..], &["run", "--release"]] {
            let result = invoke(dir.path(), args);
            assert_eq!(result.status.code(), Some(1));
            assert!(
                String::from_utf8_lossy(&result.stderr).contains(message),
                "{result:?}"
            );
        }
    }
}

#[test]
fn invalid_programs_fail_during_check() {
    let dir = project(&[""]);
    for (source, code) in [
        ("int n = ;", "CSXX1001"),
        ("int[,,] ns = new int[2,2,2]; ns[0,0] = 5;", "CSXX2010"),
        ("class NoEntry {}", "CSXX2001"),
        ("int args = 42;", "CSXX2002"),
        ("{ int x = 1; } int x = 2;", "CSXX2002"),
        ("int n = 42L;", "CSXX2003"),
        ("if (1) return;", "CSXX2003"),
        (
            "class P { static int Main() { if (false) return 1; } }",
            "CSXX2004",
        ),
        ("for (var i = 0; i < 3; ++i) {} i++;", "CSXX2005"),
        ("continue;", "CSXX2006"),
        ("var n = true + 1;", "CSXX2007"),
        ("Console.WriteLine(1);", "CSXX2008"),
        (
            "using System; Console.WriteLine(1); int Console = 1;",
            "CSXX2008",
        ),
        (
            "class P { static int F()=>1; static void Main(){ int F=F(); } }",
            "CSXX2008",
        ),
        ("A.F(); class A { private static void F() {} }", "CSXX2008"),
        ("var n = 7 / 0;", "CSXX2009"),
        ("var n = 2147483647 + 1;", "CSXX2009"),
        ("var n = -(9223372036854775808);", "CSXX2007"),
        ("var n = -9223372036854775808u;", "CSXX2007"),
    ] {
        fs::write(dir.path().join("File0.csxx"), source).unwrap();
        let output = invoke(dir.path(), &["check"]);
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(code),
            "{source}: {output:?}"
        );
    }
    assert!(!dir.path().join("bin").exists());
}
