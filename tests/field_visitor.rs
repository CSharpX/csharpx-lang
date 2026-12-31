use std::{fs, process::Command};

#[test]
fn collect_concrete_private_fields_in_declaration_order_once() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Visit.csxx");
    let body = r#"
using System;
Root root = new Model();
root.Visit();
new Empty().Visit();
class Field { public int value; public Field(int n) { value = n; } }
class Token : Field { public Token(int n) : base(n) {} }
class Bias { public int amount; public Bias(int n) { amount = n; } }
abstract class Root {
    [CSharpX.VisitFields("Read")]
    public virtual void Visit() {}
    protected void Read(string name, Field f) => Console.WriteLine($"{name}={f.value}");
    protected void Read(string name, Bias b) => Console.WriteLine($"{name}+{b.amount}");
    private readonly Token first = new Token(1);
}
abstract class Mid<T> : Root {
    private T middle;
    protected Mid(T m) { middle = m; }
}
class Empty : Mid<int> {
    public Empty() : base(9) {}
}
partial class Model : Mid<Token> {
    public Model() : base(new Token(5)) {}
    private static int skipped = 8;
    public Token Key { get; } = new Token(6);
    private Bias extra = new Bias(3);
}
partial class Model {
    private Token last = new Token(9);
}
"#;
    for (name, release) in [("last", false), ("last", true), ("changed", true)] {
        fs::write(&source, body.replace("last", name)).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_csxx"));
        command.arg("run").arg(&source);
        if release {
            command.arg("--release");
        }
        let out = command.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("first=1\nmiddle=5\nextra+3\n{name}=9\nfirst=1\n")
        );
    }
}

#[test]
fn field_visitors_reject_ambiguous_or_invalid_contracts() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("Bad.csxx");
    for (declaration, callback, sub) in [
        ("public virtual void Visit() {}", "", ""),
        ("public static void Visit() {}", "", ""),
        ("public virtual int Visit() => 1;", "", ""),
        ("public virtual void Visit(int i) {}", "", ""),
        (
            "public virtual void Visit() { System.Console.WriteLine(1); }",
            "",
            "",
        ),
        (
            "public virtual void Visit() {}",
            "void Add(string key, Root value) {}",
            "",
        ),
        (
            "public virtual void Visit() {}",
            "public void Add(string key, int value) {}",
            "",
        ),
        (
            "public virtual void Visit() {}",
            "public void Add(string key, Root value) {}",
            "public override void Visit() {}",
        ),
    ] {
        fs::write(
            &source,
            format!(
                r#"System.Console.WriteLine(1);
class Root {{ [CSharpX.VisitFields("Add")] {declaration} {callback} }}
class Child : Root {{ {sub} }}"#
            ),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("check")
            .arg(&source)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{declaration} {callback} {sub}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("CSXX1003"),
            "{out:?}"
        );
    }
}
