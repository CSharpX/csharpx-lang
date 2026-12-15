//! Cross-file generic calls must produce ordinary executable native code.
use std::{fs, process::Command};

#[test]
fn explicit_generic_methods_across_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Generic.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"/>"#,
    )
    .unwrap();
    fs::write(
        root.join("Algorithms.csxx"),
        r#"
        public static class Algorithms {
            public static T First<T>(T[] items) => items[0];
            public static T Identity<T>(T item) => item;
            public static U Second<T, U>(T a, U b) => Identity<U>(b);
            public static void Swap<T>(T[] items, int i, int j) {
                T tmp = items[i];
                items[i] = items[j];
                items[j] = tmp;
            }
            public static T[] Copy<T>(T[] items) {
                T[] result = new T[items.Length];
                int i = 0;
                foreach (T item in items) result[i++] = Identity<T>(item);
                return result;
            }
            public static T Repeat<T>(T x, int n) {
                if (n == 0) return x;
                return Repeat<T>(x, n - 1);
            }
        }
    "#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
        using System;
        int[] values = { 1, 2 };
        var copy = Algorithms.Copy<int>(values);
        Algorithms.Swap<int>(copy, 0, 1);
        Console.WriteLine(Algorithms.First<int>(values));
        Console.WriteLine(Algorithms.First<int>(copy));
        var names = new[] { "CSharpX", "LLVM" };
        Console.WriteLine(Algorithms.First<string>(names));
        Console.WriteLine(Algorithms.Second<int, double>(1, 2.5));
        Console.WriteLine(Algorithms.Repeat<bool>(true, 3));
        var point = new Point { X = (Algorithms.Identity<int>(42)) };
        Console.WriteLine(Algorithms.First<Point>(new[] { point }).X);
        struct Point { public int X; }
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["run", "--release"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"1\n2\nCSharpX\n2.5\nTrue\n42\n");
}

#[test]
fn concrete_numeric_calls_do_not_enable_unconstrained_arithmetic() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Bad.csxx"),
        "var n = Numbers.Twice<int>(3);
        class Numbers { public static T Twice<T>(T x) => x + x; }",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["check", "Bad.csxx"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("Bad.csxx:2:"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("CSXX2007"));
}
