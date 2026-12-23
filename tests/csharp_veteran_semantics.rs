//! Comprehensive ECMA-334 semantics tests for static fields, instance field
//! initializers, constructor chaining, and named arguments.
use std::{fs, process::Command};

fn run_both(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("App.csxx"), source).unwrap();
    for profile in [None, Some("--release")] {
        let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "App.csxx"])
            .args(profile)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{profile:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        // Debug builds must also emit clean debug metadata with zero LLVM/clang warnings.
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("warning:"),
            "{profile:?} emitted unexpected warning:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{profile:?} output mismatch"
        );
    }
}

fn check_err(source: &str, expected_code: &str) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Bad.csxx");
    fs::write(&file, source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["check", "Bad.csxx"])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "expected failure ({expected_code}) for:\n{source}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(expected_code),
        "expected '{expected_code}' in:\n{stderr}\nfor source:\n{source}"
    );
}

#[test]
fn static_fields_across_types_generics_cctor_cycles_and_defensive_copies() {
    run_both(
        r#"using System;
using System.Threading;
using System.Threading.Tasks;

enum Mode { Idle = 0, Active = 7 }

struct Counter {
    public int Value;
    public Counter(int v) { Value = v; }
    public int Step() {
        Value += 1;
        return Value;
    }
}

readonly struct Frozen {
    public static int Hits = 10;
    public readonly int X;
    public Frozen(int x) {
        Hits += 1;
        X = x;
    }
}

record Ticket(int Id) {
    public static int Issued = 100;
}

record struct Stamp(int Code) {
    public static int Next = 50;
}

class Box<T> {
    public static int Count = 0;
    public T Item;
    public Box(T item) {
        Item = item;
        Count++;
    }
}

struct Metric<T> {
    public static int Total = 5;
}

class Early {
    public static int Value = Late.Seed + 5;
}

class Late {
    public static int Seed = 37;
}

class CycleA {
    public static int X = CycleB.Y + 1;
}

class CycleB {
    public static int Y = CycleA.X + 1;
}

static class Store {
    public static int A = 2, B = A * 3, C = A + B;
    public static readonly Counter ReadonlyCounter = new Counter(10);
    public static Counter MutableCounter = new Counter(10);
    public static decimal Rate = 12.5m;
    public static int? Maybe = 99;
    public static Mode CurrentMode = Mode.Active;
    public static long SharedSum = 0;
}

class Program {
    static int localStatic = 3;

    static async Task Main() {
        Console.WriteLine(Early.Value);
        Console.WriteLine(CycleA.X * 10 + CycleB.Y);
        Console.WriteLine(Store.C);

        // Calling a mutating method on a static readonly struct must mutate a defensive copy.
        int stepRo = Store.ReadonlyCounter.Step();
        int stepMut = Store.MutableCounter.Step();
        Console.WriteLine(stepRo * 1000 + Store.ReadonlyCounter.Value * 10 + ( stepMut - 10 ));
        Console.WriteLine(Store.MutableCounter.Value);

        // Per-closed-generic-type static isolation on classes and structs.
        var b1 = new Box<int>(1);
        var b2 = new Box<int>(2);
        var b3 = new Box<long>(3L);
        Metric<int>.Total += 4;
        Metric<double>.Total += 20;
        Console.WriteLine(Box<int>.Count * 100 + Box<long>.Count * 10 + b1.Item + b2.Item + (int)b3.Item);
        Console.WriteLine(Metric<int>.Total * 100 + Metric<double>.Total);

        // Mutable static field on readonly struct, record, and record struct.
        var f = new Frozen(4);
        Ticket.Issued += f.X;
        Stamp.Next += 2;
        Console.WriteLine(Frozen.Hits * 1000 + Ticket.Issued + Stamp.Next);

        // Unqualified static access inside lambdas and compound updates.
        Func<int, int> bump = delta => {
            localStatic += delta;
            return localStatic;
        };
        Console.WriteLine(bump(7));

        // Diverse GC-free value types in static storage.
        Console.WriteLine((Store.Rate == 12.5m && Store.Maybe == 99 && Store.CurrentMode == Mode.Active) ? 1 : 0);

        // Atomic Interlocked operations on static fields across worker tasks, including named arguments.
        var t1 = Task.Run(() => {
            for (int i = 0; i < 100; i++) {
                Interlocked.Add(value: 2L, location1: ref Store.SharedSum);
            }
        });
        var t2 = Task.Run(() => {
            for (int i = 0; i < 100; i++) {
                Interlocked.Increment(location: ref Store.SharedSum);
            }
        });
        await Task.WhenAll(t1, t2);
        long prev = Interlocked.CompareExchange(comparand: 300L, value: 777L, location1: ref Store.SharedSum);
        Console.WriteLine(prev * 1000 + Interlocked.Read(location: ref Store.SharedSum));
    }
}
"#,
        "42\n21\n8\n11101\n11\n216\n925\n11156\n10\n1\n300777\n",
    );
}

#[test]
fn class_field_initializers_and_this_base_constructor_order() {
    run_both(
        r#"using System;

static class Trace {
    public static long Log = 0;
    public static int Step(int code) {
        Log = Log * 10 + code;
        return code;
    }
}

class BaseWidget {
    public int BaseField = Trace.Step(5);
    public int ObservedFromVirtual;

    public BaseWidget(int arg) {
        Trace.Step(6);
        // In C#, Derived's field initializers have already executed before BaseWidget's ctor body!
        ObservedFromVirtual = Observe() + arg;
    }

    public virtual int Observe() => 0;
}

class DerivedWidget : BaseWidget {
    public int First = Trace.Step(2);
    public readonly int Second = Trace.Step(3);
    public int FinalTag;

    public DerivedWidget() : this(b: Trace.Step(1), a: 100) {
        Trace.Step(8);
        FinalTag += 1;
    }

    public DerivedWidget(int a, int b) : base(arg: Trace.Step(4)) {
        Trace.Step(7);
        FinalTag = a + b;
    }

    public override int Observe() => First * 10 + Second;
}

class ImplicitInitBase {
    public int Seed = 40;
}

class ImplicitInitChild : ImplicitInitBase {
    public int Bonus = 2;
}

class Program {
    static void Main() {
        var d = new DerivedWidget();
        Console.WriteLine(Trace.Log);
        Console.WriteLine(d.ObservedFromVirtual);
        Console.WriteLine(d.FinalTag);
        var auto = new ImplicitInitChild();
        Console.WriteLine(auto.Seed + auto.Bonus);
    }
}
"#,
        "12345678\n27\n102\n42\n",
    );
}

#[test]
fn named_arguments_evaluation_order_overloads_generics_and_lvalues() {
    run_both(
        r#"using System;

delegate int BinaryOp(int left, int right);

readonly record struct RPoint(int X, int Y);

struct MutableVec {
    public int X;
    public int Y;
    public MutableVec(int x, int y) {
        X = x;
        Y = y;
    }
    public void Shift(int dx, int dy) {
        X += dx * 10;
        Y += dy;
    }
}

class Target {
    public int Tag;
    public Target(int first, int second) {
        Tag = first * 10 + second;
    }
    public int Combine(int left, int right) => Tag * 100 + left * 10 + right;
}

class Program {
    static long orderLog = 0;
    static int Step(int id) {
        orderLog = orderLog * 10 + id;
        return id;
    }

    static int Pack(int a, int b, int c) => a * 100 + b * 10 + c;

    static void Swap(ref int left, ref int right) {
        int tmp = left;
        left = right;
        right = tmp;
    }

    static void Produce(out int first, out int second) {
        first = 11;
        second = 22;
    }

    static Target MakeTarget(int tag) => new Target(second: tag, first: 9);

    static int MapSum<T>(T[] source, Func<T, int> selector) {
        int sum = 0;
        foreach (var item in source) {
            sum += selector(arg: item);
        }
        return sum;
    }

    static int Choose(int x) => 100 + x;
    static int Choose(long y) => 200 + (int)y;

    static int Mix(int a, long b) => 1000 + a * 10 + (int)b;
    static int Mix(long a, long b) => 2000 + (int)a * 10 + (int)b;

    static void Main() {
        // 1. Out-of-order value evaluation and in-position named + trailing positional.
        int x = 1;
        Console.WriteLine(Pack(c: x++, a: x++, b: x++));
        Console.WriteLine(Pack(a: 7, 8, 9));

        // 2. Out-of-order ref and out / out var evaluation order on array elements.
        int[] arr = [10, 20, 30, 40];
        int q = 0;
        Swap(right: ref arr[q++], left: ref arr[q++]);
        Console.WriteLine(arr[0] * 100 + arr[1]);

        int w = 2;
        Produce(second: out arr[w++], first: out var firstOut);
        Console.WriteLine(firstOut * 100 + arr[2]);

        // 3. Receiver expression runs before out-of-order named arguments on classes & mutable structs.
        orderLog = 0;
        int combined = MakeTarget(Step(1)).Combine(right: Step(2), left: Step(3));
        var vecs = new MutableVec[] { new MutableVec(y: 0, x: 0), new MutableVec(y: 5, x: 4) };
        vecs[Step(4) - 3].Shift(dy: Step(5), dx: Step(6));
        Console.WriteLine(orderLog);
        Console.WriteLine(combined);
        Console.WriteLine(vecs[1].X * 100 + vecs[1].Y);

        // 4. Generic method inference with lambda before collection expression via named args.
        Console.WriteLine(MapSum(selector: v => v * 10, source: [1, 2, 3]));

        // 5. Overload disambiguation by parameter name and conversion betterness.
        Console.WriteLine(Choose(y: 5) * 1000 + Choose(x: 5));
        Console.WriteLine(Mix(b: 2, a: 1));

        // 6. Record struct positional construction + named Deconstruct + delegates + stdlib intrinsics.
        int p = 1;
        var pt = new RPoint(Y: p++, X: p++);
        pt.Deconstruct(Y: out var py, X: out var px);
        Console.WriteLine(px * 10 + py);

        BinaryOp sub = (l, r) => l - r;
        Func<int, int, int> fsub = (l, r) => l - r;
        Console.WriteLine(sub(right: 3, left: 10) * 100 + fsub(arg2: 4, arg1: 19));

        Console.WriteLine("ab-cd".Replace(newValue: "X", oldValue: "cd"));
        Span<int> span = new int[] { 10, 20, 30, 40, 50 };
        var subSpan = span.Slice(length: 2, start: 2);
        Console.WriteLine(subSpan[0] * 100 + subSpan[1]);
    }
}
"#,
        "231\n789\n2010\n1122\n123456\n9132\n6410\n60\n205105\n1012\n21\n715\nab-X\n3040\n",
    );
}

#[test]
fn rejects_invalid_statics_field_initializers_and_named_arguments() {
    // Managed heap references cannot live in process-wide static fields across thread-isolated heaps.
    check_err(
        "class C { static string Text = \"hi\"; static void Main() {} }",
        "CSXX2027",
    );
    check_err(
        "class C { static int[] Items; static void Main() {} }",
        "CSXX2027",
    );
    check_err(
        "struct S { public string Name; } class C { static S Val; static void Main() {} }",
        "CSXX2027",
    );

    // Static readonly fields cannot be mutated or borrowed by ref/out outside #cctor.
    check_err(
        "class C { static readonly int X = 1; static void Main() { X = 2; } }",
        "CSXX2017",
    );
    check_err(
        "struct P { public int X; } class C { static readonly P Pt = new P(); static void Main() { Pt.X = 2; } }",
        "CSXX2017",
    );
    check_err(
        "class C { static readonly int X = 1; static void Bump(ref int v) { v++; } static void Main() { Bump(ref X); } }",
        "CSXX2017",
    );

    // Static vs instance receiver mismatches.
    check_err(
        "class C { public static int S = 1; static void Main() { var c = new C(); int x = c.S; } }",
        "CSXX2017",
    );
    check_err(
        "class C { public int I = 1; static void Main() { int x = C.I; } }",
        "CSXX2017",
    );

    // Instance field initializers cannot reference 'this', instance fields, or instance methods.
    check_err(
        "class C { int A = 1; int B = A + 1; static void Main() {} }",
        "CSXX2017",
    );
    check_err(
        "class C { int Helper() => 1; int B = Helper(); static void Main() {} }",
        "CSXX2017",
    );
    check_err(
        "class C { int A = this.GetHashCode(); static void Main() {} }",
        "CSXX2017",
    );

    // Constructor delegation cycles via : this(...).
    check_err(
        "class C { public C() : this(1) {} public C(int x) : this() {} static void Main() {} }",
        "CSXX2020",
    );

    // Named argument errors: duplicate, positional collision, out-of-position followed by unnamed, unknown name.
    check_err(
        "class C { static int F(int a, int b) => a + b; static void Main() { F(a: 1, a: 2); } }",
        "CSXX2008",
    );
    check_err(
        "class C { static int F(int a, int b) => a + b; static void Main() { F(1, a: 2); } }",
        "CSXX2008",
    );
    check_err(
        "class C { static int F(int a, int b, int c) => a + b + c; static void Main() { F(b: 2, 1, 3); } }",
        "CSXX2008",
    );
    check_err(
        "class C { static int F(int a, int b) => a + b; static void Main() { F(nope: 1, b: 2); } }",
        "CSXX2008",
    );
    check_err(
        "class C { static int Mix(int a, long b) => 1; static int Mix(long b, int a) => 2; static void Main() { Mix(b: 2, a: 1); } }",
        "CSXX2008",
    );
}
