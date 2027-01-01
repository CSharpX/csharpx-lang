use std::{fs, process::Command};

#[test]
fn specialization_compares_resolved_types_instead_of_sizes_or_names() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Identity.csxx");
    fs::write(
        &src,
        r#"
using System;
using System.Collections.Generic;
if (!Kind.IsFloat<Single>() || Kind.IsFloat<int>()) throw new Exception("specialization");
if (Kind.Same<int,uint>() || !Kind.Same<float,System.Single>()) throw new Exception("aliases");
if (Kind.Same<A.Point,B.Point>() || !Kind.Same<A.Point,A.Point>()) throw new Exception("qualified");
if ((typeof(int[])) != (typeof(System.Int32[]))) throw new Exception("array");
if (typeof(float[]) == typeof(float[,])) throw new Exception("rank");
if (typeof(List<int>) == typeof(List<uint>)) throw new Exception("closed generic");
if (!Kind.Same<List<int>,List<System.Int32>>()) throw new Exception("closed alias");
if (typeof(void) == typeof(bool)) throw new Exception("void");
if (!Kind.Pointer()) throw new Exception("pointer");
Console.WriteLine(Kind.Code<float>() + Kind.Code<int>());
static class Kind {
    public static bool Same<T,U>() => typeof(T) == typeof(U);
    public static bool IsFloat<T>() => typeof(T) == typeof(float);
    public static int Code<T>() => typeof(T) != typeof(int) ? 7 : 2;
    public static unsafe bool Pointer() => typeof(int*) == typeof(System.Int32*);
}
namespace A { public struct Point { public int X; } }
namespace B { public struct Point { public int X; } }
"#,
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .arg("run")
        .arg(&src)
        .arg("--release")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"9\n");
    let llvm = fs::read_to_string(dir.path().join("obj/Release/Identity.ll")).unwrap();
    assert!(!llvm.contains("@csxx_typeof"));
}

#[test]
fn unknown_types_and_non_comparison_typeof_report_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Invalid.csxx");
    for (expression, needle) in [
        ("typeof(Missing) == typeof(Missing)", "unknown type"),
        ("typeof(float)", "typeof is supported only"),
        ("typeof(float) == null", "typeof is supported only"),
        ("typeof(float*) == typeof(int*)", "unsafe"),
    ] {
        fs::write(&src, format!("var x = {expression};")).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("check")
            .arg(&src)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(
            !result.status.success() && err.contains(needle),
            "{expression}: {err}"
        );
    }
}
