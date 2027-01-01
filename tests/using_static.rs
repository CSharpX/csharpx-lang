use std::{fs, process::Command};

fn command() -> Command {
    Command::new(env!("CARGO_BIN_EXE_csxx"))
}

#[test]
fn linq_iterator_names_do_not_hide_static_imports_of_other_arities() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Iterators.csxx");
    fs::write(
        &src,
        r#"
using System;
using System.Linq;
using static Api;
var g = new Generator(42);
Console.WriteLine(Enumerable.Repeat(g.Seed, 2).Sum());
public static class Api {
    public class Generator {
        public int Seed;
        public Generator(int seed) { Seed = seed; }
    }
}
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"84\n");
}

#[test]
fn static_imports_share_overload_resolution_and_generic_inference() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Calls.csxx");
    fs::write(
        &src,
        r#"
using System;
using static Lib.Numbers;
using static Lib.Words;
using static Lib.Ops;
System.Console.WriteLine(Read(Id(7)));
System.Console.WriteLine(Read(Id<string>("hello")));
System.Console.WriteLine(Read(3.5));
Console.WriteLine(Apply(x => Read(x)));
namespace Lib {
    public static class Numbers {
        public static T Id<T>(T value) => value;
        public static int Read(int value) => value;
        public static int Read(double value) => 100;
    }
    public static class Words {
        public static int Read(string value) => value.Length;
    }
    public struct Ops {
        public static int Apply(Func<int, int> f, int value = 4) => f(value);
    }
}
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"7\n5\n100\n4\n");
}

#[test]
fn nearest_scope_and_enclosing_members_take_precedence() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Scopes.csxx");
    fs::write(
        &src,
        r#"
using static Lib.Outer;
System.Console.WriteLine(Get());
System.Console.WriteLine(Nested.Test.Run());
System.Console.WriteLine(Nested.Other.Run());
System.Console.WriteLine(Shadow.Run());
namespace Lib {
    public static class Outer { public static int Get() => 1; }
    public static class Inner { public static int Get() => 2; }
}
namespace Nested {
    using static Lib.Inner;
    public static class Test { public static int Run() => Get(); }
}
namespace Nested {
    public static class Other { public static int Run() => Get(); }
}
static class Shadow {
    static int Get() => 3;
    public static int Run() => Get();
}
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"1\n2\n1\n3\n");
}

#[test]
fn reject_invalid_static_imports_and_calls() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Bad.csxx");
    for (source, message) in [
        ("using static Missing.Type; return;", "CSXX2016"),
        ("using static System; return;", "CSXX2016"),
        (
            "using static A; using static B; F(1); class A { public static void F(int n) {} } class B { public static void F(int n) {} }",
            "ambiguous",
        ),
        (
            "using static A; int F = 1; F(); class A { public static void F() {} }",
            "local variable",
        ),
        (
            "using static A; F(); class A { private static void F() {} }",
            "",
        ),
        ("using static A; F(); class A { public void F() {} }", ""),
    ] {
        fs::write(&src, source).unwrap();
        let out = command().arg("check").arg(&src).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{source}: {out:?}");
        if !message.is_empty() {
            assert!(
                String::from_utf8_lossy(&out.stderr).contains(message),
                "{source}: {out:?}"
            );
        }
    }
}

#[test]
fn global_static_imports_use_referenced_sources_and_stay_in_their_project() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("Lib")).unwrap();
    fs::write(
        root.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"><ItemGroup><ProjectReference Include="Lib/Lib.csxxproj"/></ItemGroup></Project>"#,
    )
    .unwrap();
    fs::write(
        root.join("Lib/Lib.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup><OutputType>Library</OutputType></PropertyGroup></Project>"#,
    )
    .unwrap();
    fs::write(
        root.join("Lib/Api.csxx"),
        "namespace Toolkit; public static class Api { public static int Value() => 42; }",
    )
    .unwrap();
    fs::write(
        root.join("Imports.csxx"),
        "global using static Toolkit.Api;",
    )
    .unwrap();
    fs::write(root.join("App.csxx"), "System.Console.WriteLine(Value());").unwrap();
    let out = command().arg("run").arg(root).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"42\n");

    fs::write(
        root.join("Lib/Other.csxx"),
        "namespace Toolkit; public static class Other { public static int Read() => Value(); }",
    )
    .unwrap();
    let out = command().arg("check").arg(root).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("Value"),
        "{out:?}"
    );
}

#[test]
fn nested_public_static_types_resolve_through_partials_and_imports() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Nested.csxx");
    fs::write(
        &src,
        r#"
using TorchSharp;
using static TorchSharp.torch;
using static TorchSharp.torch.nn;
System.Console.WriteLine(torch.nn.Linear(2));
System.Console.WriteLine(nn.Linear(3));
System.Console.WriteLine(Linear(4));
System.Console.WriteLine(torch.nn.functional.relu(5));
System.Console.WriteLine(nn.functional.relu(6));
System.Console.WriteLine(torch.Test());
namespace TorchSharp {
    public static partial class torch {
        public static class nn {
            public static int Linear(int i) => functional.relu(i);
            public static class functional {
                public static int relu(int i) => i;
            }
        }
    }
    public static partial class torch {
        public static int Test() => nn.Linear(7);
    }
}
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(&src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"2\n3\n4\n5\n6\n7\n");
    // Public nested types capture their outer generic arguments, including
    // a nested static class with a separate type parameter of its own.
    fs::write(
        &src,
        r#"System.Console.WriteLine(new A<int>.B().Echo(17));
System.Console.WriteLine(C<string>.D<int>.Right("tag", 42));
class A<T> { public class B { public T Echo(T value) => value; } }
class C<T> { public static class D<U> { public static U Right(T left, U right) => right; } }"#,
    )
    .unwrap();
    let out = command().arg("run").arg(&src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"17\n42\n");
    for invalid in [
        "A.B.F(); class A { static class B { public static void F() {} } }",
        "var x = new A.B(); class A { private class B {} }",
        "var x = new A<int>.B(); class A<T> { private class B {} }",
        "A<int>.B<int>.F(); class A<T> { private static class B<U> { public static void F() {} } }",
        "class A { public static class A {} }",
        "class A { public static int B() => 1; public static class B {} }",
    ] {
        fs::write(&src, format!("System.Console.WriteLine(0); {invalid}")).unwrap();
        let out = command().arg("check").arg(&src).output().unwrap();
        assert!(!out.status.success(), "{invalid}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("CSXX"));
    }
}

#[test]
fn nested_instances_use_one_type_identity_across_partial_files_and_imports() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Test.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"/>"#,
    )
    .unwrap();
    fs::write(
        root.join("Factory.csxx"),
        r#"
namespace Lib;
public static partial class Factory {
    public sealed partial class Value {
        private int data;
        public Value(int x) { data = x; }
        public int First => data;
        public static Value operator +(Value a, Value b) => new Value(a.data + b.data);
    }
    public static Value Make(int x) => new Value(x);
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("Extra.csxx"),
        r#"
namespace Lib;
public static partial class Factory {
    public sealed partial class Value {
        public int this[int i] => data + i;
        public class Box {
            public Value Item;
            public Box(Value item) { Item = item; }
        }
    }
}
"#,
    )
    .unwrap();
    let main = root.join("Program.csxx");
    fs::write(
        &main,
        r#"
using System;
using Lib;
using static Lib.Factory;
Value a = Factory.Make(7);
Factory.Value b = new Value(9);
Lib.Factory.Value[] values = new Value[] { a + b, b };
Value.Box box = new Factory.Value.Box(values[0]);
Console.WriteLine(box.Item[3]);
Console.WriteLine(typeof(Value) == typeof(Lib.Factory.Value));
Console.WriteLine(b.First);
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(root).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"19\nTrue\n9\n");
    for invalid in [
        "using Lib; Value missing = null;",
        "using static Lib.Factory; Box missing = null;",
        "using Lib; var v = Factory.Make(2); System.Console.WriteLine(v.data);",
        "using static Lib.Factory; using static Other; Value v = null; public class Other { public class Value {} }",
    ] {
        fs::write(&main, invalid).unwrap();
        let out = command().arg("check").arg(root).output().unwrap();
        assert!(!out.status.success(), "{invalid}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("CSXX"));
    }
}

#[test]
fn imported_value_receivers_keep_one_evaluation_and_generic_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Receiver.csxx");
    fs::write(
        &src,
        r#"
using System;
using static Api;
Console.WriteLine(Current.Child.Read<int>(19));
Console.WriteLine(Current.Value());
Console.WriteLine(Calls);
Console.WriteLine(Shadow.Get(new Node()));
public class Node {
    public Node Child => this;
    public int Value() => 7;
    public T Read<T>(T x) => x;
}
public static class Api {
    public static int Calls;
    public static Node Current { get { Calls++; return new Node(); } }
}
public static class Shadow {
    public static int Get(Node Current) => Current.Value() + Api.Calls;
}
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(&src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"19\n7\n2\n9\n");
    fs::write(
        &src,
        r#"
using static A;
using static B;
System.Console.WriteLine(Text.ToString());
public static class A { public const string Text = "a"; }
public static class B { public const string Text = "b"; }
"#,
    )
    .unwrap();
    let out = command().arg("check").arg(&src).output().unwrap();
    assert!(
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr).contains("ambiguous imported member"),
        "{out:?}"
    );
}

#[test]
fn imported_fields_use_normal_assignment_and_shadowing_rules() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Fields.csxx");
    fs::write(
        &src,
        r#"
using System;
using static Toolkit.Cuda;
using static Toolkit.Cuda;
Console.WriteLine(cudaSuccess);
Console.WriteLine(nameof(cudaSuccess));
counter += 7;
Console.WriteLine(Toolkit.Cuda.counter);
Console.WriteLine(label);
Console.WriteLine(constant);
Console.WriteLine(Other.Run(22));
Console.WriteLine(Inner.Use.Run());
Console.WriteLine(Owner.Run());
namespace Toolkit {
    public static class Cuda {
        public const int cudaSuccess = 0;
        public static int counter = 1;
        public const string label = "cuda";
        public static readonly int constant = 72;
    }
    public static class InnerApi { public const int cudaSuccess = 42; }
}
namespace Inner {
    using static Toolkit.InnerApi;
    public static class Use { public static int Run() => cudaSuccess; }
}
static class Other {
    public static int Run(int cudaSuccess) {
        int counter = 2;
        return counter + cudaSuccess;
    }
}
static class Owner {
    private const int cudaSuccess = 3;
    public static int Run() => cudaSuccess;
}
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"0\ncudaSuccess\n8\ncuda\n72\n24\n42\n3\n");
}

#[test]
fn imported_fields_reject_ambiguous_hidden_and_readonly_members() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Invalid.csxx");
    for (body, needle) in [
        (
            "using static A; using static B; System.Console.WriteLine(X); class A { public const int X = 1; } class B { public const int X = 2; }",
            "ambiguous imported member 'X' from A, B",
        ),
        (
            "using static A; X = 2; class A { public static readonly int X = 1; }",
            "readonly",
        ),
        (
            "using static A; X = 2; class A { public const int X = 1; }",
            "",
        ),
        (
            "using static A; System.Console.WriteLine(X); class A { private static int X; }",
            "unknown local 'X'",
        ),
        (
            "using static A; System.Console.WriteLine(X); class A { public int X; }",
            "unknown local 'X'",
        ),
    ] {
        fs::write(&src, body).unwrap();
        let out = command().arg("check").arg(&src).output().unwrap();
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains(needle),
            "{body}: {out:?}"
        );
    }
}

#[test]
fn nested_method_group_hides_an_outer_constant_in_value_context() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Shadow.csxx");
    let source = r#"
using System;
Console.WriteLine(Ops.Tensor.Matches(15));
static class Ops {
    public const int bfloat16 = 15;
    public class Tensor {
        public Tensor bfloat16() => this;
        public static bool Matches(int kind) => kind == bfloat16;
    }
}
"#;
    fs::write(&src, source).unwrap();
    let out = command().arg("check").arg(&src).output().unwrap();
    assert!(!out.status.success());
    let msg = String::from_utf8_lossy(&out.stderr);
    assert!(
        msg.contains("CSXX2025") && msg.contains("'bfloat16' is a method group"),
        "{msg}"
    );
    fs::write(&src, source.replace("== bfloat16", "== Ops.bfloat16")).unwrap();
    let out = command().arg("run").arg(&src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"True\n");
}

#[test]
fn method_group_as_assignment_target_has_no_storage_but_local_wins() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Write.csxx");
    let source = r#"
System.Console.WriteLine(new C().Run());
class C {
    void Apply() {}
    public int Run() { Apply = 3; return 0; }
}
"#;
    fs::write(&src, source).unwrap();
    let out = command().arg("check").arg(&src).output().unwrap();
    assert!(!out.status.success());
    let msg = String::from_utf8_lossy(&out.stderr);
    assert!(
        msg.contains("CSXX2005")
            && msg.contains("cannot assign to 'Apply' because it is a method group"),
        "{msg}"
    );
    fs::write(
        &src,
        source.replace(
            "Apply = 3; return 0;",
            "int Apply = 1; Apply = 3; return Apply;",
        ),
    )
    .unwrap();
    let out = command().arg("run").arg(&src).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"3\n");
}

#[test]
fn nested_lookup_prefers_current_then_lexical_then_imported_members() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Nested.csxx");
    fs::write(
        &path,
        r#"using System;
using static Other;
Console.WriteLine(Lib.Outer.Inner.Test());
Console.WriteLine(Lib.Outer.Inner.Nested.Test());
Console.WriteLine(Lib.Outer.Middle.Child.Test());
Console.WriteLine(Lib.Outer.Inner.Local(5));
Console.WriteLine(Lib.Outer.Shadow.Test());
Console.WriteLine(Lib.Outer.Inner.ReadName());
Console.WriteLine(new WithBase.Inner().Get());
class WithBase {
    public const int Same = 18;
    public static int P() => 7;
    public class Inner : DirectParent { public int Get() => P() + Same; }
}
class DirectParent : Ancestor {}
class Ancestor { public const int Same = 10; public static int P() => 5; }
static class Other {
    public static int Apply(int i) => 1000;
    public const int Offset = 700;
}
namespace Lib {
    public static partial class Outer {
        private static int Count;
        private const int Offset = 3;
        private static int Apply(int i) => i + Offset;
        private static string Name => "CSXX";
        private static T Id<T>(T x) => x;

        public static class Middle {
            private static int Apply(int i) => 200 + i;
            private const int Offset = 2;
            public static class Child {
                public static int Test() => Apply(Offset);
            }
        }
    }
    public static partial class Outer {
        public static class Inner {
            public static int Test() { Count++; return Id<int>(Apply(Offset)) + Count; }
            public static int Local(int Offset) => Apply(Offset);
            public static string ReadName() => Name.Substring(0,4);
            public static class Nested {
                public static int Test() => Outer.Apply(Count + Outer.Offset);
            }
        }
        public static class Shadow {
            private static int Apply(int i) => 700 + i;
            public static int Test() => Apply(Offset);
        }
    }
}
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(&path).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"7\n7\n202\n8\n703\nCSXX\n15\n");

    for body in [
        "class Outer { private int Data; public class Inner { public int Read() => Data; } }",
        "class Outer { private int F() => 1; public class Inner { public int Read() => F(); } }",
        "class A { public class B { private const int X = 4; } public static int Read() => B.X; }",
        "class A { public class B { private static int F() => 1; } public class C { public int Read() => B.F(); } }",
        "class A { private static int F() => 1; } class AB { public class C { public int Read() => A.F(); } }",
        "class A { private static int F() => 1; public class B {} } class AB { public static int Read() => A.F(); }",
    ] {
        fs::write(&path, body).unwrap();
        let out = command().arg("check").arg(&path).output().unwrap();
        assert!(!out.status.success(), "{body}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("CSXX2"),
            "{body} {out:?}"
        );
    }
}

#[test]
fn nested_generic_types_distinguish_arity_and_merge_across_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Demo.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"/>"#,
    )
    .unwrap();
    fs::write(
        root.join("Core.csxx"),
        r#"
namespace Lib;
public static partial class Model {
    public abstract class Layer { public int Tag => 7; }
    public abstract partial class Layer<T,R> : Layer {
        public abstract R forward(T x);
    }
    public static class Cache<T> { public static int hits; }
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("More.csxx"),
        r#"
namespace Lib;
public static partial class Model {
    public abstract partial class Layer<T,R> {
        public R call(T x) { Cache<T>.hits++; return forward(x); }
    }
    public abstract class Layer<T> : Layer<T,T> { }
}
"#,
    )
    .unwrap();
    fs::write(
        root.join("Program.csxx"),
        r#"
using static Lib.Model;
Layer<int> first = new Twice();
Layer<int,int> second = first;
Layer last = second;
System.Console.WriteLine(first.call(5));
System.Console.WriteLine(second.call(6));
System.Console.WriteLine(last.Tag);
System.Console.WriteLine(Cache<int>.hits);
System.Console.WriteLine(Cache<string>.hits);
class Twice : Layer<int> {
    public override int forward(int x) => 2*x;
}
"#,
    )
    .unwrap();
    let out = command().arg("run").arg(root).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"10\n12\n7\n2\n0\n");
}

#[test]
fn global_aliases_are_project_local_and_invalidate_cached_resolutions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("Lib")).unwrap();
    fs::write(root.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"><ItemGroup><ProjectReference Include="Lib/Lib.csxxproj"/></ItemGroup></Project>"#).unwrap();
    fs::write(root.join("Lib/Lib.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk"><PropertyGroup><OutputType>Library</OutputType></PropertyGroup></Project>"#).unwrap();
    fs::write(
        root.join("Lib/Api.csxx"),
        r#"
        global using N = System.Int64;
        namespace Lib {
            public static class Api { public static int Width() => sizeof(N); }
        }
        namespace Other {
            public static class OtherApi { public static int Width() => sizeof(N); }
        }
    "#,
    )
    .unwrap();
    fs::write(
        root.join("App.csxx"),
        "System.Console.WriteLine(Api.Width() + Other.OtherApi.Width() + sizeof(N));",
    )
    .unwrap();
    let imports = root.join("Imports.csxx");
    for (ty, expected) in [("int", "20\n"), ("short", "18\n"), ("int", "20\n")] {
        fs::write(
            &imports,
            format!("global using N = {ty}; global using Api = Lib.Api;"),
        )
        .unwrap();
        let out = command()
            .env("CSXX_CACHE_DIR", root.join("cache"))
            .arg("run")
            .arg(root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, expected.as_bytes());
    }
    fs::write(&imports, "using N = int; using Api = Lib.Api;").unwrap();
    let out = command()
        .env("CSXX_CACHE_DIR", root.join("cache"))
        .arg("check")
        .arg(root)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn rejects_alias_cycles_unbound_generics_and_scope_leaks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Alias.csxx");
    for (src, diagnostic) in [
        (
            "using A=B; using B=A; System.Console.WriteLine(1);",
            "CSXX2016",
        ),
        (
            "using A=int; using B=A; System.Console.WriteLine(1);",
            "CSXX2016",
        ),
        (
            "using A=int; using A=int; System.Console.WriteLine(1);",
            "CSXX2016",
        ),
        ("using A=int; A a=1; class A{}", "CSXX2016"),
        ("using A=System; A a=default;", "CSXX2016"),
        ("using A=string?; System.Console.WriteLine(1);", "CSXX2016"),
        (
            "using A=System.Collections.Generic.List; System.Console.WriteLine(1);",
            "CSXX2014",
        ),
        (
            "using A=System.Collections.Generic.Dictionary<int>; System.Console.WriteLine(1);",
            "CSXX2014",
        ),
        (
            "using A=G; System.Console.WriteLine(1); class G<T>{}",
            "CSXX2014",
        ),
        ("using A=G; A<int> x=default; class G{}", "CSXX2014"),
        (
            "using NS=System.IO; using var s=new MemoryStream();",
            "CSXX2003",
        ),
        ("using A=int; A::X a=default;", "CSXX2016"),
        (
            "using unsafe Pointer=int*; System.Console.WriteLine(1);",
            "CSXX1003",
        ),
    ] {
        fs::write(&path, src).unwrap();
        let out = command().arg("check").arg(&path).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{src} {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(diagnostic),
            "{src} {out:?}"
        );
    }
}
