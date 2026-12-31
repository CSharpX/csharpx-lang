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
fn symbols_expose_record_properties_and_original_parameter_names() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Record.csxx");
    fs::write(
        &file,
        "namespace Demo; public record Label(int Id, string @this);",
    )
    .unwrap();
    let out = command().arg("symbols").arg(file).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let symbols: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    let declaration = symbols.iter().find(|s| s["kind"] == "class").unwrap();
    assert_eq!(declaration["record"], true);
    assert_eq!(declaration["namespace"], "Demo");
    let constructor = symbols.iter().find(|s| s["kind"] == "constructor").unwrap();
    assert_eq!(constructor["params"][0]["name"], "Id");
    assert_eq!(constructor["params"][1]["name"], "this");
    let property = symbols.iter().find(|s| s["name"] == "this").unwrap();
    assert_eq!(property["kind"], "property");
    assert_eq!(property["owner"], "Label");
    assert_eq!(property["type"], "string");
    assert_eq!(property["setter"], "init");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("#arg"));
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

#[test]
fn value_receivers_shadow_imports_but_predefined_types_keep_their_meaning() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Receivers.csxx");
    fs::write(
        &source,
        r#"
using A;
using B;
var x = new Helper();
var @int = x;
System.Console.WriteLine(int.Parse("5"));
System.Console.WriteLine(x.Read());
System.Console.WriteLine(new Wrapper().Get());
foreach (var y in new[] { x }) System.Console.WriteLine(y.Read());
System.Console.WriteLine(y.Read<int>(19));
System.Console.WriteLine(new Box<string>("abc").From(new Box<int>(23)));
class Helper {
    public int Read() => 7;
    public int Parse(string s) => 42;
}
class Wrapper {
    Helper x;
    public Wrapper() => this.x = new Helper();
    public int Get() => x.Read();
}
class Box<T> {
    T item;
    public Box(T value) => item = value;
    public int From(Box<int> other) => other.item;
}
namespace A {
    class @int { public static int Parse(string s) => 41; }
    class x {}
    static class y { public static T Read<T>(T n) => n; }
}
namespace B { class x {} }
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(source).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"5\n7\n7\n7\n19\n23\n");
}

#[test]
fn user_types_hide_imported_standard_types_even_without_methods() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Shadow.csxx");
    for (source, code) in [
        (
            "using System; var x = Math.Abs(-1); class Math {}",
            "CSXX2008",
        ),
        (
            r#"using System.IO; var x = File.Exists("x"); class File { public bool Enabled; }"#,
            "CSXX2008",
        ),
        ("return; class C<T> { public T T(T x) => x; }", "CSXX2002"),
    ] {
        fs::write(&src, source).unwrap();
        let out = command().arg("check").arg(&src).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{source}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(code),
            "{source}: {out:?}"
        );
    }
}

#[test]
fn partial_intrinsics_keep_their_own_imports_after_merge_and_cache_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup><ImplicitUsings>disable</ImplicitUsings></PropertyGroup></Project>"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        "Parts.Report<int>(); System.Console.WriteLine(Parts.Value);",
    )
    .unwrap();
    let run = || {
        command()
            .current_dir(root)
            .env("CSXX_CACHE_DIR", root.join("cache"))
            .env_remove("CSXX_NO_CACHE")
            .args(["run", "."])
            .output()
            .unwrap()
    };
    let imports = "using System; using System.IO;";
    let code = r#"static partial class Parts {
        public static int Value = Math.Abs(-23);
        public static void Report<T>() {
            Console.WriteLine(File.Exists("not-present"));
        }
    }"#;
    for (first, second) in [("A", "B"), ("B", "A")] {
        let a = root.join(format!("{first}.csxx"));
        let b = root.join(format!("{second}.csxx"));
        fs::write(&a, "static partial class Parts { }").unwrap();
        fs::write(&b, format!("{imports}\n{code}")).unwrap();
        for _ in 0..2 {
            let out = run();
            assert!(out.status.success(), "{out:?}");
            assert_eq!(out.stdout, b"False\n23\n");
        }
        fs::write(&a, format!("{imports}\nstatic partial class Parts {{ }}")).unwrap();
        for (usings, missing) in [
            ("using System;", "File.Exists"),
            ("using System.IO;", "Math.Abs"),
        ] {
            fs::write(&b, format!("{usings}\n{code}")).unwrap();
            let out = run();
            let errors = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{out:?}");
            assert!(
                errors.contains(&format!("{second}.csxx:")) && errors.contains(missing),
                "{out:?}"
            );
            fs::write(&b, format!("{imports}\n{code}")).unwrap();
            assert_eq!(run().stdout, b"False\n23\n");
        }
    }
}

#[test]
fn imported_intrinsic_method_groups_survive_partial_delegate_conversion() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("App.csxxproj"), r#"<Project Sdk="CSharpX.Sdk"/>"#).unwrap();
    fs::write(root.join("A.csxx"), "P.Run(); static partial class P { }").unwrap();
    fs::write(
        root.join("B.csxx"),
        r#"using System;
using System.IO;
static partial class P {
    public static void Run() {
        Action<string> log = Console.WriteLine;
        Action<string> full = System.Console.WriteLine;
        Func<int,int> positive = Math.Abs;
        Func<string,bool> exists = File.Exists;
        log("partial");
        Console.WriteLine(log == full);
        Console.WriteLine(positive(-7));
        Console.WriteLine(exists("does-not-exist"));
    }
}"#,
    )
    .unwrap();
    let out = command()
        .current_dir(root)
        .args(["run", "."])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"partial\nTrue\n7\nFalse\n");
}
