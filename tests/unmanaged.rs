use std::{fs, process::Command};

#[test]
fn generic_pointer_reads_and_nested_layout_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Pointer.csxx");
    fs::write(
        &src,
        r#"
using System;
unsafe {
    int v = 23;
    Console.WriteLine(Ops.Forward<int>(&v));
    float f = 41.5f;
    float* address = &f;
    Console.WriteLine(Ops.Read(address));
    Console.WriteLine(Ops.Size<Header>());
    Console.WriteLine(Ops.Size<Block<Header>>());
    Console.WriteLine(Ops.Id<decimal>(3m));
    Console.WriteLine(Ops.Id<Code>(Code.Last) == Code.Last);
    Console.WriteLine(Ops.Size<Phantom<string>>());
    Console.WriteLine(Ops.Size<nint>() == sizeof(nint));
}
enum Code { First, Last }
struct Header { public int Id; public float Weight; }
struct Block<T> { public T Payload; public int Index; }
struct Phantom<T> { public int Index; }
static unsafe class Ops {
    public static T Id<T>(T value) where T : unmanaged => value;
    public static int Size<T>() where T : unmanaged => sizeof(T);
    public static T Read<T>(T* ptr) where T : unmanaged => ptr[0];
    public static U Forward<U>(U* ptr) where U : unmanaged => Read<U>(ptr);
}
"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .arg("run")
        .arg(&src)
        .arg("--release")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"23\n41.5\n8\n12\n3\nTrue\n4\nTrue\n");
}

#[test]
fn reject_managed_layout_and_insufficient_generic_constraints() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Managed.csxx");
    for (statement, body, expected) in [
        ("Ops.Id(new Packet());", "", "Packet.Header.Name"),
        ("Ops.Id(new Wrapper<Header>());", "", ".Payload.Name"),
        ("Ops.Id(new Wrapper<string>());", "", ".Payload"),
        ("Ops.Id(new Wrapper<int[]>());", "", ".Payload"),
        ("Ops.Id(\"s\");", "", "unmanaged"),
        ("Ops.Id<int?>(null);", "", "unmanaged"),
        (
            "",
            "public static T Weak<T>(T x) where T : struct => Id<T>(x);",
            "unmanaged",
        ),
        (
            "",
            "public static T Weak<T>(T* p) where T : struct => p[0];",
            "unmanaged",
        ),
        ("", "public static T Weak<T>(T* p) => p[0];", "unmanaged"),
        (
            "",
            "public static int Weak<T>() where T : struct => sizeof(T);",
            "managed",
        ),
        (
            "",
            "public static T Weak<T>(T x) where T : unmanaged, new() => x;",
            "new()",
        ),
        (
            "",
            "public static T Weak<T>(T x) where T : class, unmanaged => x;",
            "constraint",
        ),
        (
            "",
            "public static T Weak<T>(T x) where T : unmanaged, struct => x;",
            "constraint",
        ),
    ] {
        fs::write(
            &src,
            format!(
                r#"System.Console.WriteLine(1);
{statement}
struct Packet {{ public Header Header; }}
struct Header {{ public string Name; }}
struct Wrapper<T> {{ public T Payload; }}
static unsafe class Ops {{
    public static T Id<T>(T x) where T : unmanaged => x;
    {body}
}}"#
            ),
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .arg("check")
            .arg(&src)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(expected),
            "{statement} {body}: {out:?}"
        );
    }
}
