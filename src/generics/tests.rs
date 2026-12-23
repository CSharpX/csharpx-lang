use super::*;
use crate::parser;
use std::path::Path;

fn expand_source(source: &str) -> Result<File> {
    let mut file = parser::parse(Path::new("Generic.csxx"), source)?;
    let files = std::slice::from_mut(&mut file);
    let mut expansion = expand(files)?;
    expansion.bind(
        files,
        sema::Mode::Validation,
        crate::ast::MemoryProfile::Managed,
    )?;
    expansion.validate(files.to_vec())?;
    Ok(file)
}

#[test]
fn recursive_instances_are_interned_and_unused_bodies_stay_out_of_codegen() {
    let file = expand_source(
        "var a = C.A<int>(1);
             var b = C.A<int>(2);
             var c = C.A<@int>(new @int());
             struct @int { public int Value; }
             class C {
                 public static T A<T>(T x) => B<T>(x);
                 static T B<T>(T x) => A<T>(x);
                 static U Unused<U>(U x) => x;
             }",
    )
    .unwrap();
    assert_eq!(file.structs.len(), 1);
    let methods = &file.classes[0].methods;
    assert_eq!(methods.len(), 4);
    assert!(methods.iter().all(|m| m.type_params.is_empty()));
    assert_eq!(methods.iter().filter(|m| m.ret == Type::Int).count(), 2);
    assert_eq!(
        methods
            .iter()
            .filter(|m| m.ret == Type::Struct("int".into()))
            .count(),
        2
    );
}

#[test]
fn invalid_declarations_are_checked_even_when_unused() {
    for (decl, code) in [
        ("static T Add<T>(T a, T b) => a + b;", "CSXX2007"),
        ("static T Missing<T>(T a) => null;", "CSXX2003"),
        ("static U Bad<T, U>(T x) => x;", "CSXX2003"),
        ("static T Make<T>() => new T();", "CSXX2014"),
        ("static int Length<T>(T x) => x.Length;", "CSXX2010"),
        ("static void F<T, T>() {}", "CSXX2014"),
        ("static void F<T>(int T) {}", "CSXX2014"),
        ("static void F<T>() { int T = 1; }", "CSXX2014"),
        ("static void F<T>() => F<T[]>();", "CSXX2014"),
        ("static void F<T>() {} static void F<U>() {}", "CSXX2002"),
        ("static void F<T>() where T : struct, new() {}", "CSXX1003"),
    ] {
        let source = format!("class C {{ {decl} }}");
        let error = expand_source(&source).expect_err(decl).to_string();
        assert!(error.contains(code), "{decl}: {error}");
    }
}

#[test]
fn calls_require_valid_arguments_and_obey_name_lookup() {
    for (call, code) in [
        ("C.Id(null);", "CSXX2014"),
        ("C.Id<>(1);", "CSXX1003"),
        ("C.Id<int, int>(1);", "CSXX2014"),
        ("C.Id<Unknown>(1);", "CSXX2014"),
        ("C.Id<int>(false);", "CSXX2003"),
        ("C.Private<int>(1);", "CSXX2008"),
        ("C.Missing<int>(1);", "CSXX2014"),
        ("int C = 0; C.Id<int>(1);", "CSXX2008"),
    ] {
        let source = format!(
            "{call} class C {{
                public static T Id<T>(T x) => x;
                static T Private<T>(T x) => x;
            }}"
        );
        let error = expand_source(&source).expect_err(call).to_string();
        assert!(error.contains(code), "{call}: {error}");
    }
    let error = expand_source(
        "class C {
                static T Id<T>(T x) => x;
                static void Run() { int Id = 0; Id<int>(1); }
            }",
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("CSXX2008"), "{error}");
    let error = expand_source("C.Id<int>(1, 2); class C { public static T Id<T>(T x) => x; }")
        .unwrap_err()
        .to_string();
    assert!(error.contains("C.Id<int>"), "{error}");
}

#[test]
fn struct_instances_are_shared_across_fields_parameters_and_constructors() {
    let file = expand_source(
        "Box<Box<int>> both = Factory.Wrap<Box<int>>(new Box<int> { Value = 3 });
         struct Box<T> { public T Value; }
         struct Holder { public Box<int>[] Items; }
         struct Unused<T> { public T Value; }
         class Factory {
             public static Box<T> Wrap<T>(T item) => new Box<T> { Value = item };
         }",
    )
    .unwrap();
    assert_eq!(file.structs.len(), 3);
    assert!(file.structs.iter().all(|s| s.type_params.is_empty()));
    let names: HashSet<_> = file.structs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        HashSet::from(["Holder", "Box<int>", "Box<Box<int>>"])
    );
    assert_eq!(
        file.classes[0].methods[0].ret,
        Type::Struct("Box<Box<int>>".into())
    );
}

#[test]
fn invalid_unused_generic_structs_and_expanding_recursion_are_diagnosed() {
    for (source, code) in [
        ("struct A<T, T> {}", "CSXX2014"),
        ("struct A<T> { public T A; }", "CSXX2002"),
        ("struct A<T> { public T T; }", "CSXX2002"),
        ("struct A<T> { public T X, X; }", "CSXX2002"),
        ("struct A<T> { public Missing X; }", "CSXX2003"),
        ("struct A<T> {} struct A {}", "CSXX2002"),
        ("struct A<T> { public A<T> Self; }", "CSXX2010"),
        (
            "struct A<T> { public B<T> B; } struct B<T> { public A<T> A; }",
            "CSXX2010",
        ),
        ("struct A<T> { public A<A<T>>[] Children; }", "CSXX2014"),
        (
            "struct Pair<T,U> {} struct A<T> { public A<Pair<T,T>> Child; }",
            "CSXX2014",
        ),
        (
            "struct Box<T> {} class C { static void F<T>() => F<Box<T>>(); }",
            "CSXX2014",
        ),
    ] {
        let err = expand_source(source).expect_err(source).to_string();
        assert!(err.contains(code), "{source}: {err}");
    }
}
