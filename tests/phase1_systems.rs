use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn csxx() -> &'static str {
    env!("CARGO_BIN_EXE_csxx")
}

fn run_source(source: &str, extra_flags: &[&str]) -> String {
    run_with_env(source, extra_flags, &[])
}

fn run_with_env(source: &str, extra_flags: &[&str], vars: &[(&str, &str)]) -> String {
    let dir = tempdir().unwrap();
    let src = dir.path().join("app.csxx");
    fs::write(&src, source).unwrap();
    let mut cmd = Command::new(csxx());
    cmd.arg("build").arg(&src).arg("--print-path");
    for flag in extra_flags {
        cmd.arg(flag);
    }
    let build = cmd.output().unwrap();
    assert!(
        build.status.success(),
        "build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let bin = String::from_utf8_lossy(&build.stdout).trim().to_owned();
    let run = Command::new(&bin)
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run failed (code {:?}):\nstdout: {}\nstderr: {}",
        run.status.code(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n")
}

fn check_rejects(source: &str, expected_code: &str, expected_snippet: &str) {
    let dir = tempdir().unwrap();
    let src = dir.path().join("bad.csxx");
    fs::write(&src, source).unwrap();
    let out = Command::new(csxx())
        .args(["check", src.to_str().unwrap()])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success()
            && stderr.contains(expected_code)
            && stderr.contains(expected_snippet)
            && !stderr.contains("panicked"),
        "expected {expected_code} ({expected_snippet}), got:\n{stderr}"
    );
}

#[test]
fn struct_interfaces_static_abstract_and_o1_type_switch_dispatch() {
    let source = r#"
using System;

public interface IMetric
{
    int Weight { get; }
    static abstract int ZeroWeight { get; }
    static abstract int Combine(int a, int b);
    static virtual int ScaleFactor => 10;
    static virtual int Scale(int v) => v * 10;
    int Measure(int factor);
}

public readonly struct Vec2 : IMetric
{
    public readonly int X;
    public readonly int Y;

    public Vec2(int x, int y)
    {
        X = x;
        Y = y;
    }

    public int Weight => X + Y;
    public static int ZeroWeight => 0;
    public static int Combine(int a, int b) => a + b;
    public int Measure(int factor) => (X + Y) * factor;
}

public record struct Packet(int Header, int Payload) : IMetric
{
    public int Weight => Header + Payload;
    public static int ZeroWeight => 1;
    public static int Combine(int a, int b) => a + b + 1;
    public static int ScaleFactor => 2;
    public static int Scale(int v) => v * 2;
    public int Measure(int factor) => (Header + Payload) * factor;
}

public interface IShape
{
    int Area();
}

public sealed class Rect : IShape
{
    public int W;
    public int H;
    public int Area() => W * H;
}

public sealed class Square : IShape
{
    public int S;
    public int Area() => S * S;
}

public sealed class Tri : IShape
{
    public int B;
    public int H;
    public int Area() => (B * H) / 2;
}

public static class Algorithms
{
    public static int Aggregate<T>(T first, T second) where T : struct, IMetric
    {
        int acc = T.ZeroWeight;
        acc = T.Combine(acc, first.Weight);
        acc = T.Combine(acc, second.Measure(T.ScaleFactor));
        return T.Scale(acc);
    }
}

public static class Program
{
    public static void Main()
    {
        var v1 = new Vec2(3, 4);
        var v2 = new Vec2(1, 2);
        Console.WriteLine(Algorithms.Aggregate(v1, v2));

        var p1 = new Packet(2, 3);
        var p2 = new Packet(4, 1);
        Console.WriteLine(Algorithms.Aggregate(p1, p2));

        IShape[] shapes = [
            new Rect { W = 3, H = 5 },
            new Square { S = 4 },
            new Tri { B = 6, H = 4 }
        ];
        int totalArea = 0;
        foreach (var s in shapes)
        {
            totalArea += s.Area();
        }
        Console.WriteLine(totalArea);
    }
}
"#;
    // Vec2: acc = 0 -> Combine(0, 7)=7 -> Combine(7, 3*10=30)=37 -> Scale(37)=370
    // Packet: acc = 1 -> Combine(1, 5)=7 -> Combine(7, 5*2=10)=18 -> Scale(18)=36
    // Shapes: 15 + 16 + 12 = 43
    assert_eq!(run_source(source, &[]), "370\n36\n43\n");
}

#[test]
fn struct_interfaces_work_in_freestanding_profile_and_reject_missing_members() {
    let freestanding_src = r#"
public interface IHashStep
{
    static abstract uint Seed { get; }
    uint Step(uint state);
}

public readonly struct XorStep : IHashStep
{
    public readonly uint Mask;
    public XorStep(uint mask) { Mask = mask; }
    public static uint Seed => 7u;
    public uint Step(uint state) => state ^ Mask;
}

public static class Kernel
{
    public static uint Run<T>(T step) where T : struct, IHashStep
    {
        return step.Step(T.Seed);
    }

    public static int Main()
    {
        uint v = Run(new XorStep(15u));
        return v == 8u ? 0 : 1;
    }
}
"#;
    assert_eq!(
        run_source(freestanding_src, &["--memory-profile", "freestanding"]),
        ""
    );

    check_rejects(
        r#"
public interface IReq { static abstract int Magic(); }
public struct Bad : IReq { }
public static class P { public static void Main() {} }
"#,
        "CSXX2018",
        "does not implement static abstract member",
    );

    check_rejects(
        r#"
public interface IReq { int Value { get; } }
public struct Bad : IReq { }
public static class P { public static void Main() {} }
"#,
        "CSXX2018",
        "does not implement",
    );
}

#[test]
fn option_result_and_exhaustive_switch_expressions() {
    let source = r#"
using System;

public enum OpStatus
{
    Pending,
    Ready,
    Done
}

public enum ParseErr
{
    Empty,
    Overflow
}

public static class Program
{
    static Result<int, ParseErr> ParseSmall(string text)
    {
        if (string.IsNullOrEmpty(text))
            return Result.Err<int, ParseErr>(ParseErr.Empty);
        if (text.Length > 2)
            return Result.Err<int, ParseErr>(ParseErr.Overflow);
        return Result.Ok<int, ParseErr>(int.Parse(text));
    }

    static string DescribeStatus(OpStatus s) => s switch
    {
        OpStatus.Pending => "P",
        OpStatus.Ready => "R",
        OpStatus.Done => "D"
    };

    static int EvalOption(Option<int> opt) => opt switch
    {
        { IsSome: true, Value: var v } => v * 2,
        { IsNone: true } => -1
    };

    static string EvalResult(Result<int, ParseErr> res) => res switch
    {
        { IsOk: true, Value: var v } => $"ok:{v}",
        { IsError: true, Error: ParseErr.Empty } => "err:empty",
        { IsError: true, Error: ParseErr.Overflow } => "err:overflow"
    };

    public static void Main()
    {
        bool flag = true;
        int bit = flag switch { true => 1, false => 0 };
        Console.WriteLine(bit);
        Console.WriteLine(DescribeStatus(OpStatus.Ready));

        var some = Option.Some(21);
        Option<int> none = Option<int>.None;
        Console.WriteLine(EvalOption(some));
        Console.WriteLine(EvalOption(none));
        Console.WriteLine(none.UnwrapOr(99));

        Console.WriteLine(EvalResult(ParseSmall("42")));
        Console.WriteLine(EvalResult(ParseSmall("")));
        Console.WriteLine(EvalResult(ParseSmall("999")));

        int? maybe = 7;
        int unwrapped = maybe switch
        {
            int x => x + 1,
            null => 0
        };
        Console.WriteLine(unwrapped);
    }
}
"#;
    assert_eq!(
        run_source(source, &[]),
        "1\nR\n42\n-1\n99\nok:42\nerr:empty\nerr:overflow\n8\n"
    );

    check_rejects(
        r#"
public enum Color { Red, Green, Blue }
public static class P
{
    public static int F(Color c) => c switch
    {
        Color.Red => 1,
        Color.Green => 2
    };
    public static void Main() {}
}
"#,
        "CSXX2036",
        "Color.Blue",
    );

    check_rejects(
        r#"
using System;
public static class P
{
    public static int F(Option<int> o) => o switch
    {
        { IsSome: true, Value: var x } => x
    };
    public static void Main() {}
}
"#,
        "CSXX2036",
        "Option.None",
    );

    check_rejects(
        r#"
using System;
public static class P
{
    public static int F(Result<int, string> r) => r switch
    {
        { IsOk: true, Value: var x } => x
    };
    public static void Main() {}
}
"#,
        "CSXX2036",
        "Result.Error",
    );
}

#[test]
fn generalized_struct_spans_ref_structs_and_scoped_escape_safety() {
    let source = r#"
using System;

public struct Vec3
{
    public int X;
    public int Y;
    public int Z;
}

public enum Channel
{
    R = 1,
    G = 2,
    B = 3
}

public ref struct VecReader
{
    private ReadOnlySpan<Vec3> _items;
    private int _pos;

    public VecReader(ReadOnlySpan<Vec3> items)
    {
        _items = items;
        _pos = 0;
    }

    public int Remaining => _items.Length - _pos;

    public Vec3 Next()
    {
        var v = _items[_pos];
        _pos++;
        return v;
    }

    public ReadOnlySpan<Vec3> Tail() => _items.Slice(_pos);
}

public static class SpanHelpers
{
    public static Span<Vec3> SelectWindow(Vec3[] backing, scoped ReadOnlySpan<Vec3> scratch)
    {
        int offset = scratch.Length > 0 ? scratch[0].X : 0;
        return backing.AsSpan(offset, 2);
    }

    public static VecReader OpenTail(Vec3[] backing)
    {
        var reader = new VecReader(backing);
        reader.Next();
        return reader;
    }
}

public static class Program
{
    public static void Main()
    {
        Span<Vec3> scratch = stackalloc Vec3[2];
        scratch.Fill(new Vec3 { X = 1, Y = 10, Z = 100 });
        scratch[1] = new Vec3 { X = 2, Y = 20, Z = 200 };

        var heap = new Vec3[4];
        scratch.CopyTo(heap.AsSpan(1, 2));
        heap[0] = new Vec3 { X = 9, Y = 9, Z = 9 };

        Span<Vec3> win = SpanHelpers.SelectWindow(heap, scratch);
        Console.WriteLine(win[0].Y + win[1].Y);

        var reader = SpanHelpers.OpenTail(heap);
        Console.WriteLine(reader.Remaining);
        var first = reader.Next();
        Console.WriteLine(first.Z);

        Span<Channel> chans = stackalloc Channel[3];
        chans[0] = Channel.R;
        chans[1] = Channel.G;
        chans[2] = Channel.B;
        int sum = 0;
        foreach (var c in chans)
        {
            sum += (int)c;
        }
        Console.WriteLine(sum);
    }
}
"#;
    assert_eq!(run_source(source, &[]), "30\n3\n100\n6\n");

    // Reject ref struct escaping via stackalloc constructor argument.
    check_rejects(
        r#"
using System;
public ref struct Wrap
{
    public Span<int> Data;
    public Wrap(Span<int> d) { Data = d; }
}
public static class P
{
    public static Wrap Leak()
    {
        Span<int> s = stackalloc int[4];
        var w = new Wrap(s);
        return w;
    }
    public static void Main() {}
}
"#,
        "CSXX2028",
        "escape the method",
    );

    // Reject storing ref struct inside ordinary struct or class.
    check_rejects(
        r#"
using System;
public ref struct Wrap { public Span<int> Data; }
public struct BadHolder { public Wrap Inner; }
public static class P { public static void Main() {} }
"#,
        "CSXX2028",
        "field cannot store",
    );

    // Reject returning a scoped local even if backed by heap array.
    check_rejects(
        r#"
using System;
public static class P
{
    public static Span<int> Bad(int[] arr)
    {
        scoped Span<int> s = arr;
        return s;
    }
    public static void Main() {}
}
"#,
        "CSXX2028",
        "scoped",
    );
}

#[test]
fn must_dispose_linear_raii_enforces_dispose_and_move_at_compile_time() {
    let source = r#"
using System;

public static class Log
{
    public static int Active;
    public static int Disposed;
}

[MustDispose]
public struct Lease : IDisposable
{
    public int Id;
    private bool _active;

    public Lease(int id)
    {
        Id = id;
        _active = true;
        Log.Active++;
    }

    public Lease Move()
    {
        var moved = new Lease { Id = Id, _active = _active };
        Id = 0;
        _active = false;
        return moved;
    }

    public void Dispose()
    {
        if (_active)
        {
            _active = false;
            Log.Active--;
            Log.Disposed++;
        }
    }
}

public static class Consumers
{
    public static int Peek(in Lease lease) => lease.Id;

    public static int Consume(Lease lease)
    {
        int id = lease.Id;
        lease.Dispose();
        return id;
    }

    public static Lease MakeAndTransfer(int baseId)
    {
        using var temp = new Lease(baseId);
        return temp.Move();
    }
}

public static class Program
{
    public static void Main()
    {
        using (var scopedLease = new Lease(10))
        {
            Console.WriteLine(Consumers.Peek(in scopedLease));
        }

        var transferred = Consumers.MakeAndTransfer(25);
        Console.WriteLine(Consumers.Consume(transferred));
        Console.WriteLine($"{Log.Active}:{Log.Disposed}");
    }
}
"#;
    assert_eq!(run_source(source, &[]), "10\n25\n0:2\n");

    // CSXX2034: forgotten dispose before scope exit.
    check_rejects(
        r#"
using System;
[MustDispose]
public struct Lease { public int Id; public Lease(int id) { Id = id; } public void Dispose() {} }
public static class P
{
    public static void Main()
    {
        var l = new Lease(1);
        Console.WriteLine(l.Id);
    }
}
"#,
        "CSXX2034",
        "must be disposed or moved",
    );

    // CSXX2034: disposed on only one branch.
    check_rejects(
        r#"
using System;
[MustDispose]
public struct Lease { public int Id; public Lease(int id) { Id = id; } public void Dispose() {} }
public static class P
{
    public static void Run(bool flag)
    {
        var l = new Lease(1);
        if (flag)
        {
            l.Dispose();
        }
    }
    public static void Main() => Run(true);
}
"#,
        "CSXX2034",
        "must be disposed or moved",
    );

    // CSXX2034: overwriting a live MustDispose local.
    check_rejects(
        r#"
using System;
[MustDispose]
public struct Lease { public int Id; public Lease(int id) { Id = id; } public void Dispose() {} }
public static class P
{
    public static void Main()
    {
        var l = new Lease(1);
        l = new Lease(2);
        l.Dispose();
    }
}
"#,
        "CSXX2034",
        "cannot overwrite live",
    );

    // CSXX2035: use after Move().
    check_rejects(
        r#"
using System;
[MustDispose]
public struct Lease
{
    public int Id;
    public Lease(int id) { Id = id; }
    public Lease Move() => new Lease { Id = Id };
    public void Dispose() {}
}
public static class P
{
    public static void Main()
    {
        var a = new Lease(1);
        var b = a.Move();
        Console.WriteLine(a.Id);
        b.Dispose();
    }
}
"#,
        "CSXX2035",
        "use of moved or disposed",
    );

    // CSXX2035: double Dispose().
    check_rejects(
        r#"
using System;
[MustDispose]
public struct Lease { public int Id; public Lease(int id) { Id = id; } public void Dispose() {} }
public static class P
{
    public static void Main()
    {
        var a = new Lease(1);
        a.Dispose();
        a.Dispose();
    }
}
"#,
        "CSXX2035",
        "cannot dispose",
    );
}

#[test]
fn result_payloads_survive_copies_and_gc_without_a_public_layout_contract() {
    let source = r#"using System;
class Program {
    static Result<string, string> Make(int x)
    {
        if (x == 0) return Result.Ok<string, string>("ok:" + x);
        return Result.Err<string, string>("error:" + x);
    }
    static string Render(Result<string, string> item) => item switch
    {
        { IsOk: true, Value: var v } => v,
        { IsError: true, Error: var e } => e
    };
    static void Main() {
        var ok = Make(0);
        var err = Make(1);
        var copy = err;
        for (int i = 0; i < 500; i++) { err = Make(i); }
        Console.WriteLine(Render(ok));
        Console.WriteLine(Render(copy));
        Console.WriteLine(err.Error);
    }
}"#;
    for flags in [vec![], vec!["--release"]] {
        assert_eq!(
            run_with_env(source, &flags, &[("CSXX_GC_STRESS", "1")]),
            "ok:0\nerror:1\nerror:499\n"
        );
    }
}
