//! Native layouts for generic value types, including nested and array fields.
use std::{fs, process::Command};

#[test]
fn nested_structs_and_generic_factories_across_namespaces() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Values.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"/>"#,
    )
    .unwrap();
    fs::write(
        root.join("Values.csxx"),
        r#"
        namespace Data.Core;
        public struct Box<T> { public T Value; }
        public struct Pair<L, R> { public L Left; public R Right; }
        public struct Buffer<T> { public T[] Items; }
        public struct Node<T> { public T Value; public Node<T>[] Children; }
        public struct Holder { public Box<int> Count; }
    "#,
    )
    .unwrap();
    fs::write(
        root.join("Builders.csxx"),
        r#"
        namespace Other { public struct Box<T> { public T Item; } }
        namespace Data.Tools {
            using Data.Core;
            public static class Builders {
                public static Box<T> Make<T>(T item) => new Box<T> { Value = item };
                public static int Get(Box<int> b) => b.Value;
                public static Box<T>[] Pack<T>(T[] values) {
                    var result = new Box<T>[values.Length];
                    int i = 0;
                    foreach (T value in values) result[i++] = Make<T>(value);
                    return result;
                }
            }
        }
    "#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
        using System;
        using Data.Core;
        using Data.Tools;
        Box<Box<int>> nested = Data.Tools.Builders.Make<Data.Core.Box<int>>(Builders.Make<int>(21));
        var holder = new Holder { Count = nested.Value };
        holder.Count.Value *= 2;
        Console.WriteLine(Builders.Get(holder.Count));
        Console.WriteLine(nested.Value.Value);
        var pair = new Data.Core.Pair<Box<int>, string> { Left = holder.Count, Right = "ok" };
        Console.WriteLine(pair.Right + pair.Left.Value);
        var other = new Other.Box<double> { Item = 1.25 };
        Console.WriteLine(other.Item);
        Box<int>[] boxes = Builders.Pack<int>(new[] { 1, 2, 3 });
        var buffer = new Buffer<Box<int>> { Items = boxes };
        buffer.Items[1].Value += 4;
        foreach (Box<int> b in boxes) Console.WriteLine(b.Value);
        var tree = new Node<int> { Children = new Node<int>[1] };
        tree.Children[0].Value = 9;
        Console.WriteLine(tree.Children[0].Value);
    "#,
    )
    .unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .arg("run")
            .args(profile)
            .output()
            .unwrap();
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(output.stdout, b"42\n21\nok42\n1.25\n1\n6\n3\n9\n");
    }
}

#[test]
fn incompatible_generic_structs_and_invalid_templates_fail_during_check() {
    let dir = tempfile::tempdir().unwrap();
    for (source, code) in [
        (
            "Box<int> b = new Box<string>(); struct Box<T> { public T Value; }",
            "CSXX2003",
        ),
        (
            "var b = new Box<int> { Value = false }; struct Box<T> { public T Value; }",
            "CSXX2003",
        ),
        ("var b = new Box<int, bool>(); struct Box<T> {}", "CSXX2014"),
        ("var b = new Box(); struct Box<T> {}", "CSXX2014"),
        ("var b = new Box<int[]>(); struct Box<T> {}", "CSXX2014"),
        ("return; struct Bad<T> { public Bad<T> Next; }", "CSXX2010"),
        (
            "return; struct Bad<T> { public Bad<Bad<T>>[] Next; }",
            "CSXX2014",
        ),
        ("return; struct Bad<T> { public T X, X; }", "CSXX2002"),
        (
            "using Tools; return;
             class C {
                 static T Builder<T>(T x) => x;
                 static int Run() => Builder.Get<int>(1);
             }
             namespace Tools {
                 public static class Builder { public static T Get<T>(T x) => x; }
             }",
            "CSXX2008",
        ),
    ] {
        fs::write(dir.path().join("Invalid.csxx"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Invalid.csxx"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(code),
            "{source}: {output:?}"
        );
    }
}
