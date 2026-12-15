use serde_json::Value;
use std::{fs, process::Command};

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_csxx"))
}

#[test]
fn nested_scopes_give_precedence_to_local_types_and_isolate_imports() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Scope.csxx");
    fs::write(
        &src,
        r#"
using System;
Console.WriteLine(Green.Tools.Run());
Console.WriteLine(Blue.Tools.Run());
Console.WriteLine(Demo.Sub.Tools.Run());
namespace A { public static class Value { public static int Get() => 1; } }
namespace B { public static class Value { public static int Get() => 2; } }
namespace Green {
    using A;
    public static class Tools { public static int Run() => Value.Get(); }
}
namespace Blue {
    using B;
    public static class Tools { public static int Run() => Value.Get(); }
}
namespace Demo {
    public struct Record { public int X; }
    namespace Sub {
        using A;
        public static class Value { public static int Get() => 3; }
        public static class Tools {
            public static int Run() {
                var r = new Record { X = Value.Get() };
                return r.X;
            }
        }
    }
}"#,
    )
    .unwrap();
    let out = command().arg("run").arg(src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"1\n2\n3\n");
}

#[test]
fn bad_imports_ambiguous_or_shadowed_names_are_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Bad.csxx");
    for (source, expected) in [
        ("using Missing; return 1;", "unknown namespace"),
        (
            "using A; using B; var x = new P(); namespace A { struct P {} } namespace B { struct P {} }",
            "ambiguous",
        ),
        (
            "using A; using B; P.Run(); namespace A { class P { public static void Run() {} } } namespace B { class P {} }",
            "ambiguous",
        ),
        (
            "using A; int P = 1; P.Run(); namespace A { class P { public static void Run() {} } }",
            "local variable",
        ),
        (
            "return 0; class Name {} namespace Name { struct P {} }",
            "both a namespace and a type",
        ),
        (
            "namespace A; namespace B; class C { static void Main() {} }",
            "CSXX1003",
        ),
        (
            "namespace A; namespace B { class C { static void Main() {} } }",
            "CSXX1003",
        ),
        ("namespace A; return 0;", "CSXX1003"),
        (
            "using Hidden; Box.M(); namespace Hidden { class Box { private static void M() {} } }",
            "private",
        ),
        (
            "var x = new Point(); namespace Demo { struct Point {} }",
            "unknown type",
        ),
        (
            "namespace Demo; class Invalid { static void Main() {} static int Invalid() => 3; }",
            "enclosing type",
        ),
    ] {
        fs::write(&src, source).unwrap();
        let out = command().arg("check").arg(&src).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{source}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{source}: {out:?}"
        );
    }
}

#[test]
fn symbols_use_original_identifiers_and_utf8_columns_even_with_a_broken_consumer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("Core")).unwrap();
    fs::write(root.join("App.csxxproj"),r#"<Project Sdk="CSharpX.Sdk"><ItemGroup><ProjectReference Include="Core/Core.csxxproj"/></ItemGroup></Project>"#).unwrap();
    fs::write(root.join("App.csxx"), "using Demo.Core; var value = ;").unwrap();
    fs::write(root.join("Core/Core.csxxproj"),r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup><OutputType>Library</OutputType></PropertyGroup></Project>"#).unwrap();
    let library = "\u{feff}namespace Demo.Core;\n/*🌍*/ public struct Frame<T> { public T Data; }\npublic class Factory { public static Frame<T> Make<T>(T item) => new Frame<T> { Data = item }; static void Hidden() {} }";
    fs::write(root.join("Core/Types.csxx"), library).unwrap();
    let out = command().arg("symbols").arg(root).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let symbols: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(symbols.len(), 5);
    for symbol in &symbols {
        assert_eq!(symbol["namespace"], "Demo.Core");
        let file = symbol["file"].as_str().unwrap();
        assert!(std::path::Path::new(file).is_absolute() && file.ends_with("Types.csxx"));
        let line = library
            .lines()
            .nth(symbol["line"].as_u64().unwrap() as usize - 1)
            .unwrap();
        let word = &line[symbol["column"].as_u64().unwrap() as usize - 1..];
        assert!(
            word.starts_with(symbol["name"].as_str().unwrap()),
            "{symbol:?}"
        );
    }
    let make = symbols.iter().find(|e| e["name"] == "Make").unwrap();
    assert_eq!(make["type"], "Frame<T>");
    assert_eq!(make["params"][0]["type"], "T");
    assert_eq!(make["typeParams"][0], "T");
    assert_eq!(make["owner"], "Factory");
    assert_eq!(
        symbols.iter().find(|e| e["name"] == "Hidden").unwrap()["public"],
        false
    );
}
