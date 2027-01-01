//! Exercise binding through native execution, including interface dispatch.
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
        assert!(output.status.success(), "{profile:?}: {output:?}");
        assert_eq!(
            output.stdout,
            expected.as_bytes(),
            "{profile:?}: {output:?}"
        );
    }
}

#[test]
fn overloads_respect_exact_types_widening_arity_and_argument_order() {
    run_both(
        r#"using System;
using Demo;
Console.WriteLine(Demo.Numbers.Pick(1));
Console.WriteLine(Numbers.Pick(1L));
Console.WriteLine(Numbers.Pick(1f));
Console.WriteLine(Numbers.Pick(1.0));
Console.WriteLine(Numbers.Widen(1));
Console.WriteLine(Numbers.Widen(1L));
Console.WriteLine(Numbers.Widen(1f));
Console.WriteLine(Numbers.Pick());
int i = 1;
Console.WriteLine(Numbers.Pair(i++, i++));
Console.WriteLine(i);
Console.WriteLine(Numbers.Pick(Numbers.Id<int>(Numbers.Pick(2))));
namespace Demo {
    static class Numbers {
        public static int Pick(double x) => 4;
        public static int Pick(float x) => 3;
        public static int Pick(long x) => 2;
        public static int Pick(int x) => 1;
        public static int Pick() => 0;
        public static int Widen(double x) => 40;
        public static int Widen(float x) => 30;
        public static int Widen(long x) => 20;
        public static int Pair(long a, int b) => 0;
        public static int Pair(int a, long b) => 0;
        public static int Pair(int a, int b) => 10 * a + b;
        public static T Id<T>(T value) => value;
    }
}
"#,
        "1\n2\n3\n4\n20\n20\n30\n0\n12\n3\n1\n",
    );
}

#[test]
fn constructors_and_methods_bind_by_receiver_and_visibility() {
    run_both(
        r#"using System;
var c = new Counter(1);
Console.WriteLine(c.Value);
Console.WriteLine(Counter.Build(1).Value);
Console.WriteLine(new Counter().Value);
Console.WriteLine(c.Pick(1));
Console.WriteLine(Counter.Pick(1));
Console.WriteLine(c.Read());
Console.WriteLine(Counter.ReadStatic());
Console.WriteLine(c.Hidden(1));
Console.WriteLine(c.Local());
Console.WriteLine(new Box<int>(7).Read());
Console.WriteLine(new Box<string>().Read("fallback"));
class Counter {
    public int Value { get; }
    public Counter() => Value = 0;
    public Counter(long x) => Value = 2;
    private Counter(int x) => Value = 1;
    public static Counter Build(int x) => new Counter(x);
    public int Pick(int x) => 3;
    public static int Pick(long x) => 4;
    public int Read() => Pick(1);
    public static int ReadStatic() => Pick(1);
    private int Hidden(int x) => 5;
    public int Hidden(long x) => 6;
    public int Local() => this.Hidden(1);
}
class Box<T> {
    T value;
    public Box() {}
    public Box(T x) => value = x;
    public T Read() => value;
    public T Read(T fallback) => Choose(fallback, value, 1);
    static T Choose(T first, T second, double index) => second;
    static T Choose(T first, T second, long index) => first;
}
"#,
        "2\n1\n0\n3\n4\n3\n4\n6\n5\n7\nfallback\n",
    );
}

#[test]
fn a_main_overload_with_parameters_is_an_ordinary_method() {
    run_both(
        r#"class Program {
    static int Main(int value) => value + 1;
    static void Main(string[] args) => System.Console.WriteLine(Main(41));
}
"#,
        "42\n",
    );
}

#[test]
fn interface_dispatch_selects_exact_signatures_and_most_specific_reference() {
    run_both(
        r#"using System;
using Demo;
var worker = new Worker();
IWorker contract = worker;
Console.WriteLine(contract.Run(1));
Console.WriteLine(contract.Run(1L));
Console.WriteLine(Route.Pick(worker));
Console.WriteLine(Route.Pick(contract));
Console.WriteLine(Route.Pick(null));
Console.WriteLine(Route.Pick(new Other()));
Console.WriteLine(Route.Read(new Other()));
Console.WriteLine(new Route(null).Kind);
namespace Demo {
    interface IWorker { int Run(int i); int Run(long n); }
    class Worker : IWorker {
        public int Run(long x) => 2;
        public int Run(int y) => 1;
    }
    class Other : IWorker {
        public int Run(int i) => 5;
        public int Run(long n) => 6;
    }
    class Route {
        public int Kind;
        public Route(IWorker x) => Kind = 7;
        public Route(Worker x) => Kind = 8;
        public static int Pick(IWorker w) => 4;
        public static int Pick(Worker w) => 3;
        public static int Read(IWorker w) => w.Run(1);
        public static int Read(Worker w) => w.Run(1L);
    }
}
"#,
        "1\n2\n3\n4\n3\n4\n5\n8\n",
    );
}

#[test]
fn closed_collection_types_and_generic_interface_signatures_remain_distinct() {
    run_both(
        r#"using System;
using System.Collections.Generic;
var items = new List<int> { 1, 2, 3 };
var measure = new Measure<int>();
IMeasure<int> contract = measure;
Console.WriteLine(Route.Size(items));
Console.WriteLine(Route.Size(new List<long> { 1, 2 }));
Console.WriteLine(contract.Size(items));
Console.WriteLine(contract.Size(new[] { 1, 2 }));
Console.WriteLine(Route.Use(measure));
interface IMeasure<T> {
    int Size(List<T> items);
    int Size(T[] items);
}
class Measure<T> : IMeasure<T> {
    public int Size(T[] items) => 10 + items.Length;
    public int Size(List<T> items) => 20 + items.Count;
}
static class Route {
    public static int Size(List<int> items) => 30 + items.Count;
    public static int Size(List<long> items) => 40 + items.Count;
    public static int Use(IMeasure<long> m) => 0;
    public static int Use(IMeasure<int> m) => m.Size(new[] { 1 });
}
"#,
        "33\n42\n23\n12\n11\n",
    );
}

fn check_error(path: &std::path::Path, source: &str) -> String {
    fs::write(path.join("Bad.csxx"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(path)
        .args(["check", "Bad.csxx"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn private_candidates_do_not_affect_external_overload_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    for args in ["", "true", "null"] {
        let error = |extra: &str| {
            check_error(
                dir.path(),
                &format!(
                    "C.F({args}); class Hidden {{}} class C {{
                        public static void F(string x) {{}}
                        public static void F(int[] x) {{}}
                        {extra}
                    }}"
                ),
            )
        };
        assert_eq!(
            error(""),
            error(
                "private static void F(Hidden x) {} private static void F(bool b) {} private static void F() {}"
            )
        );
    }
}

fn reject(cases: &[(&str, &str)]) {
    let dir = tempfile::tempdir().unwrap();
    for &(source, diagnostic) in cases {
        let error = check_error(dir.path(), source);
        assert!(error.contains(diagnostic), "{source}: {error}");
    }
}

#[test]
fn ambiguous_or_inapplicable_overloads_report_at_the_call() {
    reject(&[
        (
            r#"R.Range(0,1,0);
enum Kind { Byte, Long }
class S { public static implicit operator S(int v) => new S(); }
class R {
    public static void Range(S start,S stop,Kind? dtype=null,string device=null,bool grad=false) {}
    public static void Range(S start,S stop,S step,Kind? dtype=null,string device=null,bool grad=false) {}
}"#,
            "Argument 3 can bind to 'dtype' or 'step'",
        ),
        (
            "C.F(3); class C { public static void F(int a, int b=0) {} public static void F(int a, int b=0, bool c=false) {} }",
            "CSXX2008: ambiguous call",
        ),
        (
            "C.F(0); enum E { A } class C { public static void F(E? dtype) {} public static void F(long dim) {} }",
            "CSXX2008: ambiguous call",
        ),
        (
            "C.F(1, 1); class C { public static void F(int x, long y) {} public static void F(long x, int y) {} }",
            "CSXX2008: ambiguous call",
        ),
        (
            "new C(null); class C { public C(int[] x) {} public C(string s) {} }",
            "ambiguous call between 'C(int[])' and 'C(string)'",
        ),
        (
            "new C().F(new C()); interface I {} interface J {} class C : I, J { public void F(I i) {} public void F(J j) {} }",
            "CSXX2008: ambiguous call",
        ),
        (
            "C.F(true); class C { public static void F(int x) {} public static void F(string s) {} }",
            "CSXX2003: no overload",
        ),
        (
            "C.F(); class C { public static void F(int x) {} public static void F(int x, int y) {} }",
            "CSXX2008: no overload",
        ),
        (
            "C.F(1L); class C { public static void F(int x) {} public void F(long y) {} }",
            "CSXX2017",
        ),
        (
            "new C().F(1L); class C { public void F(int x) {} public static void F(long y) {} }",
            "CSXX2017",
        ),
    ]);
}

#[test]
fn duplicate_signatures_and_mismatched_interface_contracts_are_rejected() {
    reject(&[
        (
            "return; class C { private int F(int x) => 0; public static long F(int y) => 1; }",
            "CSXX2002: duplicate method signature 'C.F(int)'",
        ),
        (
            "class C { static int Main() => 0; static void Main() {} }",
            "CSXX2002",
        ),
        (
            "class C { static int Main() => 0; static void Main(string[] args) {} }",
            "CSXX2001",
        ),
        (
            "return; interface I { void F(int[] x); int F(int[] y); }",
            "CSXX2002",
        ),
        (
            "return; class C<T> { void F(T x) {} void F(T y) {} }",
            "CSXX2002",
        ),
        (
            "return; interface I { void F(int x); void F(long y); } class C : I { public void F(int x) {} public void F(double x) {} }",
            "CSXX2018",
        ),
        (
            "return; interface I { void F(int x); } class C : I { public void F(long x) {} private void F(int x) {} }",
            "CSXX2018",
        ),
    ]);
}

#[test]
fn a_full_argument_list_breaks_a_tie_after_conversion_quality() {
    run_both(
        include_str!("compatibility/match/optional_preference.csxx"),
        "1\n3\n6\n8\n9\n12\n",
    );
}

#[test]
fn nullable_enum_and_tensor_dimension_overloads_follow_roslyn() {
    run_both(
        include_str!("compatibility/match/reduce_overload.csxx"),
        "1\n2\n3\n1\n1\n",
    );
}

#[test]
fn ambiguous_call_hints_respect_visible_names_and_skip_extension_receivers() {
    let dir = tempfile::tempdir().unwrap();
    let err = |source| check_error(dir.path(), source);
    let diagnostic = err(r#"
var c = new Child();
c.F(null);
class Parent {
    public virtual void F(string oldName) {}
    public virtual void F(int[] oldArg) {}
}
class Child : Parent {
    public override void F(string text) {}
    public override void F(int[] array) {}
}"#);
    assert!(
        diagnostic.contains("Argument 1 can bind to 'text' or 'array'"),
        "{diagnostic}"
    );
    let diagnostic = err(r#"
new Target().F(1, null);
class Target {}
static class Ext {
    public static void F(this Target t, int n, string text) {}
    public static void F(this Target t, int n, int[] array) {}
}"#);
    assert!(
        diagnostic.contains("Argument 2 can bind to 'text' or 'array'"),
        "{diagnostic}"
    );
    for source in [
        "C.F(null); class C { public static void F(string x=null,int[] y=null){} public static void F(int[] y=null,string x=null){} }",
        "C.F(null); class C { public static void F(string x){} public static void F(int[] x){} }",
        "C.F(null,null); class C { public static void F(params string[] words){} public static void F(params int[][] arrays){} }",
    ] {
        let diagnostic = err(source);
        assert!(diagnostic.contains("ambiguous call"), "{diagnostic}");
        assert!(!diagnostic.contains("can bind to"), "{diagnostic}");
    }
}

#[test]
fn implicit_explicit_lifted_and_in_conversions_follow_roslyn() {
    run_both(
        include_str!("compatibility/match/conversion_operator.csxx"),
        "2\n2\n15\n30\n8\n100\n22\n12\n102\n202\n202\n27\n8\n22\n27\n34\n43\n56\n18\n7\n7\n14\n214\n-1\n-2\n17\n217\n5\n7\nempty\n7\n17\n101\n123\n135\n2\n3\n3\n",
    );
}

#[test]
fn reject_invalid_and_ambiguous_user_conversions() {
    reject(&[
        (
            include_str!("compatibility/reject/conversion_operator_chain.csxx"),
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/conversion_operator_ambiguous.csxx"),
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/conversion_operator_self.csxx"),
            "CSXX1003",
        ),
        (
            include_str!("compatibility/reject/conversion_operator_duplicate.csxx"),
            "CSXX2002",
        ),
        (
            include_str!("compatibility/reject/conversion_operator_base.csxx"),
            "CSXX1003",
        ),
        (
            include_str!("compatibility/reject/conversion_operator_as.csxx"),
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/conversion_operator_explicit.csxx"),
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/conversion_operator_interface.csxx"),
            "CSXX1003",
        ),
        (
            include_str!("compatibility/reject/conversion_operator_unrelated.csxx"),
            "CSXX1003",
        ),
    ]);
}

#[test]
fn priorities_are_per_declaring_type_and_follow_applicability() {
    // This program also runs unchanged with C# 14 / .NET 10.
    run_both(
        r#"using System;
using System.Runtime.CompilerServices;
using static First;
using static Second;
Console.WriteLine(Attention.Run(1));
Console.WriteLine(Attention.Run(1,casual:true));
Console.WriteLine(Attention.Run(1,gqa:true));
Console.WriteLine(Attention.Widen(1));
Console.WriteLine(Attention.Skip(1));
Console.WriteLine(Attention.Choose(1));
Console.WriteLine(Attention.Prefer(1));
Console.WriteLine(Attention.Compare(1));
Console.WriteLine(Attention.Apply(x => x+1));
Console.WriteLine(Separate(1));
var derived = new Child();
Console.WriteLine(derived.Pick(1));
Console.WriteLine(new Sample(1).Choice);
public static class Attention
{
    [OverloadResolutionPriority(1)]
    public static int Run(int q, bool casual=false) => casual ? 1 : 0;
    public static int Run(int q, bool casual=false, bool gqa=false) => 2;
    public static int Widen(int x) => -1;
    [OverloadResolutionPriority(1+2)]
    public static int Widen(double x) => 3;
    [OverloadResolutionPriority(5)]
    public static int Skip(string x) => -1;
    public static int Skip(int x) => 4;
    [System.Runtime.CompilerServices.OverloadResolutionPriorityAttribute(-1)]
    public static int Choose(int x) => -1;
    public static int Choose(long x) => 5;
    [OverloadResolutionPriority(5)]
    public static int Prefer<T>(T x) => 6;
    public static int Prefer(int x) => -1;
    [OverloadResolutionPriority(1)]
    public static int Compare(int x) => 7;
    [OverloadResolutionPriority(1)]
    public static int Compare(double x) => -1;
    public static int Apply(Func<int,int> f) => -1;
    [OverloadResolutionPriority(2)]
    public static int Apply(Func<long,long> f) => (int)f(7);
}
public static class First
{
    [OverloadResolutionPriority(99)]
    public static int Separate(double n) => -1;
}
public static class Second
{
    public static int Separate(int n) => 9;
}
public class Parent
{
    [OverloadResolutionPriority(1)]
    public virtual int Pick(double value) => -1;
    public int Pick(int value) => -1;
}
public class Child : Parent
{
    public override int Pick(double value) => 10;
}
public class Sample
{
    public int Choice;
    public Sample(int n) { Choice = -1; }
    [OverloadResolutionPriority(1)]
    public Sample(long n) { Choice = 11; }
}
"#,
        "0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n",
    );
}

#[test]
fn priority_declaration_diagnostics() {
    reject(&[
        (
            "class C { [OverloadResolutionPriority(1)] public void F() {} }",
            "requires 'using System.Runtime.CompilerServices;'",
        ),
        (
            "using System.Runtime.CompilerServices; class C { [OverloadResolutionPriority(1),OverloadResolutionPriority(2)] public void F() {} }",
            "duplicate OverloadResolutionPriority",
        ),
        (
            "using System.Runtime.CompilerServices; class C { [OverloadResolutionPriority(1.5)] public void F() {} }",
            "constant int",
        ),
        (
            "using System.Runtime.CompilerServices; class C { [OverloadResolutionPriority(2147483648)] public void F() {} }",
            "constant int",
        ),
        (
            "using System.Runtime.CompilerServices; class C { [OverloadResolutionPriority(1)] static C() {} }",
            "cannot be applied",
        ),
        (
            "using System.Runtime.CompilerServices; class A { public virtual int F() => 1; } class B : A { [OverloadResolutionPriority(2)] public override int F() => 2; }",
            "cannot be applied",
        ),
    ]);
}
