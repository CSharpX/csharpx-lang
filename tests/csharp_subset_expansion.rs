//! End-to-end integration tests for the expanded C# 14 language subset:
//! - Multi-variable local declarations and multi-clause `for` headers & comma updates
//! - Raw string literals (`"""..."""`) and raw interpolated strings (`$"""..."""`, `$$"""..."""`)
//! - `nameof(...)` (with contextual fallback) and `sizeof(T)` (predefined + `unsafe` unmanaged)
//! - `const` fields & `const` locals (with forward refs, `stackalloc`, `switch`/`is` patterns)
//! - Explicit `static T()` constructors, `static` auto-properties, and auto-property initializers
//! - Optional/default parameters, `params T[]` variadic calls, and `in` readonly by-ref parameters
//! - `throw` expressions (`??`, `??=`, `?:`, `switch` arms, `=>`)
//! - Target-typed `new(...)` and collection expressions `[...]` for `Span<T>`, `List<T>`, `HashSet<T>`

use std::{fs, process::Command};

#[test]
fn csharp_14_subset_expansion_runs_identically_in_debug_and_release() {
    let dir = tempfile::tempdir().unwrap();
    let src = r#"using System;
using System.Collections.Generic;

// 1. Multi-local declarations & multi-clause for loops
int left = 1, right = 8, acc = 0;
for (int i = 0, j = 5; i < j; i++, j--)
{
    acc += (i + 1) * j;
}
Console.WriteLine($"multi:{left},{right},{acc}");

// 2. Raw strings & raw interpolated strings with C# 11 dedenting & multi-$ braces
string json = """
    {
      "name": "CSharpX",
      "ok": true
    }
    """;
int ver = 14;
string rawInterp = $$"""
    lang={{ver}} {literal}
    """;
Console.WriteLine(json.Contains("\"CSharpX\"") && !json.StartsWith(" "));
Console.WriteLine(rawInterp);

// 3. nameof(...) & sizeof(T)
Console.WriteLine($"{nameof(Config)}|{nameof(Config.BasePort)}|{nameof(Box<>)}|{sizeof(int)},{sizeof(decimal)},{sizeof(bool)}");
unsafe
{
    Console.WriteLine($"unsafe_sz:{sizeof(Vec2)},{sizeof(nint) >= 4}");
}

// 4. const fields + const locals + stackalloc + pattern matching
const int BufLen = 4;
const int Magic = Config.BasePort + BufLen;
Span<int> scratch = stackalloc int[BufLen];
scratch[0] = Magic;
bool matchedConst = scratch[0] is Magic;
Console.WriteLine($"const:{Magic},{matchedConst},{Config.ServiceTag}:{Config.BannerCode}");

// 5. Property initializers + target-typed new(...)
Config c1 = new();
Config c2 = new("0.0.0.0") { Retries = 9 };
List<Vec2> pts = [new(1, 2), new(3)];
HashSet<int> uniq = [10, 20, 10, 30];
Span<int> inlineSpan = [4, 5, 6];
ReadOnlySpan<int> roSpan = [7, 8];
Console.WriteLine($"cfg:{c1.Host}:{c1.Port}:{c1.Retries}|{c2.Host}:{c2.Port}:{c2.Retries}|pts:{pts[0].X + pts[1].Y}|uniq:{uniq.Count}|sp:{inlineSpan[2] + roSpan[1]}");

// 6. Optional params, params T[], named args, and `in` defensive copy
Console.WriteLine($"opt:{Ops.Calc(1)}|{Ops.Calc(1, c: 2)}|{Ops.Calc(1, 2, 3, Mode.Fast)}");
Console.WriteLine($"params:{Ops.SumAll("hi")}|{Ops.SumAll("hi", 10, 20, 30)}|{Ops.SumAll("hi", [5, 6])}|{Ops.FirstOrFallback(99)}|{Ops.FirstOrFallback(99, 42, 43)}");

Vec2 orig = new(10, 20);
RoPair ro = new(3, 4);
int inRes1 = Ops.InspectVec(in orig, in ro);
int inRes2 = Ops.InspectVec(new Vec2(10, 20), ro);
Console.WriteLine($"in:{orig.X},{orig.Y},{inRes1},{inRes2}");

// 7. throw expressions (??, ??=, ?:, switch)
Console.WriteLine(Ops.RequireText("valid"));
int caught = 0;
try { Ops.RequireText(null); } catch (ArgumentNullException) { caught++; }
string? maybe = null;
try { string x = maybe ??= throw new InvalidOperationException("null-assign"); } catch (InvalidOperationException) { caught++; }
try { int y = caught == 2 ? throw new ArithmeticException("ternary") : 0; } catch (ArithmeticException) { caught++; }
try { Ops.Classify(99); } catch (ArgumentOutOfRangeException) { caught++; }
Console.WriteLine($"throws:{caught},{Ops.Classify(2)}");

enum Mode { Fast = 1, Safe = 2 }

struct Vec2
{
    public int X;
    public int Y;
    public static int BootBias;

    static Vec2()
    {
        BootBias = 100;
    }

    public Vec2(int x, int y = 5)
    {
        X = x;
        Y = y;
    }

    public int MutateIfNotDefensive()
    {
        X += 999;
        return X + Y;
    }
}

readonly struct RoPair
{
    public readonly int A;
    public readonly int B;
    public RoPair(int a, int b) { A = a; B = b; }
    public int Sum() => A + B;
}

class Config
{
    public const int BasePort = PortOffset + 8000;
    public const int PortOffset = 80;
    public const string ServiceTag = "csxx-core";

    public static int StaticSeq = 10;
    public static int BootOrder { get; set; } = NextSeq();
    public static int BannerCode { get; private set; } = 1;

    static Config()
    {
        BannerCode = BootOrder * 10000 + BasePort;
    }

    static int NextSeq()
    {
        StaticSeq += 5;
        return StaticSeq;
    }

    public int Port { get; set; } = BasePort;
    public string Host { get; } = "127.0.0.1";
    public int Retries { get; init; } = 3;

    public Config() { }
    public Config(string host, int port = BasePort)
    {
        Host = host;
        Port = port;
    }
}

class Box<T>
{
    public T Value;
    public Box(T v) { Value = v; }
}

static class Ops
{
    public static int Calc(int a, int b = 10, int c = 20, Mode m = Mode.Safe)
        => a + b * 2 + c * 3 + (int)m;

    public static int SumAll(string prefix, params int[] items)
    {
        int acc = prefix.Length;
        for (int i = 0; i < items.Length; i++) acc += items[i];
        return acc;
    }

    public static T FirstOrFallback<T>(T fallback, params T[] values)
        => values.Length > 0 ? values[0] : fallback;

    public static int InspectVec(in Vec2 v, in RoPair ro)
    {
        // Calling a mutating method on non-readonly struct `in Vec2` MUST run on a defensive copy!
        int mutatedCopy = v.MutateIfNotDefensive();
        return mutatedCopy + v.X + ro.Sum();
    }

    public static string RequireText(string? s)
        => s ?? throw new ArgumentNullException(nameof(s));

    public static int Classify(int code) => code switch
    {
        1 => 10,
        2 => 20,
        _ => throw new ArgumentOutOfRangeException(nameof(code))
    };
}
"#;

    let file = dir.path().join("Subset14.csxx");
    fs::write(&file, src).unwrap();

    let expected = "\
multi:1,8,22
True
lang=14 {literal}
Config|BasePort|Box|4,16,1
unsafe_sz:8,True
const:8084,True,csxx-core:158080
cfg:127.0.0.1:8080:3|0.0.0.0:8080:9|pts:6|uniq:3|sp:14
opt:83|29|15
params:2|62|13|99|42
in:10,20,1046,1046
valid
throws:4,20
";

    for flag in [None, Some("--release")] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
        cmd.current_dir(dir.path()).args(["run", "Subset14.csxx"]);
        if let Some(f) = flag {
            cmd.arg(f);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "mode={flag:?} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let actual = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(actual, expected, "mismatch in mode={flag:?}");
    }
}

#[test]
fn csharp_14_subset_rejects_const_cycles_in_mutations_and_invalid_sizeof() {
    let dir = tempfile::tempdir().unwrap();
    let cases: &[(&str, &str)] = &[
        (
            "Console.WriteLine(C.A); class C { public const int A = B + 1; public const int B = A + 1; }",
            "CSXX2009",
        ),
        (
            "S v = default; K.Bad(in v); struct S { public int X; } static class K { public static void Bad(in S s) { s.X = 1; } }",
            "CSXX2010",
        ),
        (
            "using System; Console.WriteLine(sizeof(S)); struct S { public int X; }",
            "CSXX2015",
        ),
        ("Console.WriteLine(nameof(DoesNotExistAnywhere));", "CSXX"),
    ];

    for (i, (source, code)) in cases.iter().enumerate() {
        let path = dir.path().join(format!("Bad{i}.csxx"));
        fs::write(&path, source).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .arg("check")
            .arg(&path)
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected failure for: {source}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(code),
            "expected '{code}' in stderr for `{source}`, got:\n{stderr}"
        );
    }
}
