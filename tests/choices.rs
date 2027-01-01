//! Native branch, nullable reference and rectangular storage regressions.
use std::{
    fs,
    process::{Command, Output},
};

fn invoke(source: &str, verb: &str, release: bool) -> Output {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("App.csxx"), source).unwrap();
    Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args([verb, "App.csxx"])
        .args(release.then_some("--release"))
        .env("CSXX_GC_STRESS", "1")
        .output()
        .unwrap()
}

fn profiles(source: &str, expected: &str) {
    for release in [false, true] {
        let out = invoke(source, "run", release);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{err}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{err}");
        assert!(!err.contains("invalid debug info"), "{err}");
    }
}

#[test]
fn complex_arithmetic_matches_roslyn() {
    profiles(
        include_str!("compatibility/match/complex_arithmetic.csxx"),
        "True\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\n",
    );
}

#[test]
fn complex_extremes_matches_roslyn() {
    profiles(
        include_str!("compatibility/match/complex_extremes.csxx"),
        "True\nTrue\nTrue\nFalse\nTrue\n1\nTrue\nTrue\nTrue\nTrue\nTrue\n",
    );
}

#[test]
fn explicit_extents_matches_roslyn() {
    profiles(
        include_str!("compatibility/match/explicit_extents.csxx"),
        "6\n3\n5\n15\n",
    );
}

#[test]
fn boxed_object_dispatch_and_payloads_match_roslyn() {
    profiles(
        include_str!("compatibility/match/boxed_exact.csxx"),
        "True\nFalse\n17\n17\nbad number\nnull\nTrue\n36\nFalse\n36\nhi\nhi\nTrue\n6\nFalse\nTrue\nFalse\nTrue\nFalse\nFalse\nFalse\nFalse\n123\n17\nTrue\nFalse\n17\n",
    );
    profiles(
        include_str!("compatibility/match/boxed_gc.csxx"),
        "True\nTrue\nTrue\nPlain\nSystem.Object\nTrue\nTrue\nTrue\nSystem.Int32[,]\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\nTrue\n",
    );
    profiles(
        include_str!("compatibility/match/boxed_keys.csxx"),
        "4\nint\nlong\nstring\ncustom\nTrue\n3\nTrue\n5\nTrue a\n2\n",
    );
}

#[test]
fn boxed_objects_forbid_ref_like_values_and_implicit_unboxing() {
    for source in [
        include_str!("compatibility/reject/boxed_span.csxx"),
        include_str!("compatibility/reject/boxed_ref.csxx"),
        include_str!("compatibility/reject/boxed_as.csxx"),
        include_str!("compatibility/reject/boxed_implicit.csxx"),
    ] {
        let out = invoke(source, "check", false);
        assert!(!out.status.success(), "{source}");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains("CSXX2003"), "{error}");
    }
}

#[test]
fn shared_sources_preserve_order_and_skip_unselected_paths() {
    profiles(
        include_str!("compatibility/match/conditional_chain.csxx"),
        "skipped\nempty\nabsent\nready\n1\n42\n",
    );
    profiles(
        include_str!("compatibility/match/decisions.csxx"),
        "small\nmiddle\neven\nother\n5\n6\n6\n2\n8\nTrue\nFalse\n1\nFalse\nTrue\nsquare\n",
    );
    profiles(
        include_str!("compatibility/match/nullable.csxx"),
        "-1\nmissing\n1:first\n9\nJames\n0\nTrue\n",
    );
    profiles(
        include_str!("compatibility/match/rectangular_array.csxx"),
        "1,2 -> 42\n2:2x3=6\n61\n4\n9\n2\n",
    );
}

#[test]
fn conditional_temporaries_and_indexers_survive_collection() {
    profiles(
        r#"using System;
using System.Collections.Generic;
var words = new List<string>() { null, "right" };
var map = new Dictionary<string, string>();
map["left"] = null;
int calls = 0;
int i = 0;
words[i++] ??= Build.Text(++calls);
words[i++] ??= Build.Text(++calls);
map[Build.Key(ref calls)] ??= words[0];
map[Build.Key(ref calls)] ??= Build.Text(++calls);
string? empty = default;
for (int n = 0; n < 12; n++)
{
    string value = n is >= 0 && n < 12 ? Build.Text(n) : Build.Text(++calls);
    string message = (empty ?? value) + Build.Text(7);
    if (n == 11) Console.WriteLine(message);
}
Console.WriteLine($"{calls}:{i}:{map["left"]}:{words[1]}");
static class Build
{
    public static string Key(ref int calls) { calls++; return "left"; }
    public static string Text(int value)
    {
        string s = "n" + value;
        for (int j = 0; j < 5; j++) { string other = s + j; }
        return s;
    }
}"#,
        "n11n7\n3:2:n1:right\n",
    );
}

#[test]
fn matrix_worker_handoff_preserves_embedded_references() {
    profiles(
        r#"using System;
using System.Threading.Tasks;
var result = await Factory.Rows();
int i = 0;
do
{
    string temp = "extra" + ++i;
    if (i < 12) continue;
    break;
} while (true);
Console.WriteLine(result[1, 0].Text);
Factory.Set(ref result[1, 0], "changed");
Console.WriteLine(result[1, 0].Text);
struct Row { public string Text; }
static class Factory
{
    public static void Set(ref Row row, string value) { row.Text = value; }
    public static async Task<Row[,]> Rows()
    {
        var rows = new Row[2, 1];
        for (int i = 0; i < 2; i++) rows[i, 0].Text = "row" + i;
        return rows;
    }
}"#,
        "row1\nchanged\n",
    );
}

#[test]
fn diagnoses_bad_patterns_shapes_and_skipped_writes() {
    for (src, expected) in [
        (
            "switch (1) { case 1: default: break; }",
            "own switch section",
        ),
        (
            "var s = 1 switch { 1 => 1, 0x1 => 2, _ => 3 };",
            "duplicate switch arm",
        ),
        (
            "var s = 1 switch { 1 => 1, 1 when true => 2, _ => 3 };",
            "duplicate switch arm",
        ),
        ("var s = 1 switch { 1.0 => 1, _ => 3 };", "CSXX2003"),
        ("string s = null; s?.Length;", "CSXX1001"),
        (
            "class P { static int Main() { do { break; } while(true); } }",
            "CSXX2004",
        ),
        (
            include_str!("compatibility/reject/fallthrough.csxx"),
            "CSXX1003",
        ),
        (
            include_str!("compatibility/reject/skipped_assignment.csxx"),
            "CSXX2021",
        ),
        ("var a = 1 switch { 1 => 2 };", "discard arm"),
        (
            "var a = 1 switch { 1 => 2, 1 => 3, _ => 4 };",
            "duplicate switch arm",
        ),
        (
            "switch (1) { case 2: if (true) break; break; }",
            "trailing switch break",
        ),
        ("string a = null; var b = a ?? 1;", "CSXX2003"),
        ("int i = 2; i ??= 7;", "CSXX2007"),
        ("System.Nullable<int?> i = null;", "does not satisfy"),
        (
            "struct Row {} class MainClass { static void Main() { Row? x = 1; } }",
            "CSXX2003",
        ),
        ("string s = null; int x = s?.Length;", "CSXX2003"),
        ("var x = default;", "target type"),
        (
            include_str!("compatibility/reject/extent_order.csxx"),
            "CSXX2010",
        ),
        (
            include_str!("compatibility/reject/extent_dynamic.csxx"),
            "CSXX2009",
        ),
        (
            include_str!("compatibility/reject/extent_wide.csxx"),
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/extent_empty.csxx"),
            "CSXX2010",
        ),
        (
            include_str!("compatibility/reject/extent_vector.csxx"),
            "CSXX2010",
        ),
        (
            include_str!("compatibility/reject/extent_ragged.csxx"),
            "CSXX1003",
        ),
        ("int[,] bad = {{1}, {1,2}};", "equal row lengths"),
        ("int[,,] bad = {{{1}}, {{1,2}}};", "equal row lengths"),
        (
            "var a = new int[2,2,3]; a[0,1,1,1]=1;",
            "expected 3 array indices",
        ),
        ("int[,,] a = new int[2,2];", "CSXX2003"),
        ("var a = new int[2,2,-1];", "negative array length"),
        ("var a = new int[2,2,0.5];", "CSXX2003"),
        ("int[,,] a = { {1,2} };", "nested rectangular"),
        ("int[,] a = new int[1,2]; a[1] = 7;", "CSXX"),
        ("int[,] a = new int[-1,2];", "negative array length"),
        ("int[,] a = new int[1UL,-1L];", "negative array length"),
        ("int[] a = new int[long.MinValue];", "negative array length"),
        ("string s = \"s\"; var c = s[0L];", "CSXX2003"),
        ("long n = 1L; int i = n;", "CSXX2003"),
        ("int[] a = new int[0.5];", "CSXX2003"),
        ("int[,] a = new int[1,2]; a[0,1] = false;", "CSXX2003"),
        (
            "int x; do { if (true) break; x = 1; } while(false); System.Console.WriteLine(x);",
            "CSXX2021",
        ),
    ] {
        let out = invoke(src, "check", false);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(expected) && !err.contains("panicked"),
            "{src}: {err}"
        );
    }
}

#[test]
fn array_dimensions_and_subscripts_accept_wide_integers_once() {
    profiles(
        include_str!("compatibility/match/wide_array.csxx"),
        "8\nindex\nlength\nindex\nlength\nindex\nlength\nindex\nlength\ncast matrix\nunsigned\nunsigned overflow\nunchecked\nconstant length\nwide dimension\n3\n12\n1193\n101\n11931\n",
    );
    // A high word must not disappear merely because a rectangular
    // array uses an i32 runtime API for each coordinate.
    profiles(
        r#"
using System;
int[,] m = new int[2L,2UL];
long offset = 4294967297L;
try { m[offset,0] = 7; }
catch (IndexOutOfRangeException) { Console.WriteLine("row"); }
try { m[0,long.MinValue] = 12; }
catch (IndexOutOfRangeException) { Console.WriteLine("col"); }
Console.WriteLine(m[1,0]+m[0,0]);
"#,
        "row\ncol\n0\n",
    );
}

#[test]
fn erased_arrays_keep_exact_runtime_type_rank_and_identity() {
    profiles(
        include_str!("compatibility/match/arraybase.csxx"),
        "17\n11\nwrong element\nTrue\nTrue\nFalse\n6\nTrue\n0\n",
    );
    profiles(
        include_str!("compatibility/match/arraymore.csxx"),
        "True\nTrue\nTrue\nTrue\n25\n9\n8\n2\n4294967295\nTrue\nTrue\nTrue\n",
    );
    profiles(
        include_str!("compatibility/match/arrayfactory.csxx"),
        "3:24:3:9.5\n0:7\nabc24\n0\n3\n",
    );
}

#[test]
fn erased_arrays_protect_nominal_types_and_saved_references() {
    profiles(
        r#"using System;
Array x = new A[2,1,1];
((A[,,])x)[1,0,0].Label = "cell" + x.Length;
var holder = new Holder { Value = x };
for (int i=0;i<80;i++) { var tmp = new string[] { "gc"+i }; }
Console.WriteLine(((A[,,])holder.Value)[1,0,0].Label);
Console.WriteLine(x is B[,,]);
Console.WriteLine(x is A[,]);
Array y = new int[2][];
Console.WriteLine(y is int[,]);
Console.WriteLine(y is int[][]);
Array z = new bool[] {true};
try { var wrong=(byte[])z; } catch (InvalidCastException) { Console.WriteLine("bool"); }
Array text = "left:right".Split(':');
Console.WriteLine(((string[])text)[1]);
struct A { public string Label; }
struct B { public string Label; }
class Holder { public Array Value; }"#,
        "cell2\nFalse\nFalse\nFalse\nTrue\nbool\nright\n",
    );
}

#[test]
fn erased_array_bounds_and_scalar_aliases_survive_gc_and_worker_transfer() {
    profiles(
        include_str!("compatibility/match/arraybounds.csxx"),
        "0:5:-1\n6:2:0:2\n9:0:8\n0:1\nlower\nupper\nlength\n",
    );
    profiles(
        r#"using System;
using System.Runtime.InteropServices;
var m = new int[2,2,2];
m[1,0,1] = 71;
Array erased = m;
int[] v = Array.TryGetFlatView<int>(erased);
if (v.Rank != 1 || v.Length != 8 || v[5] != 71 || erased.Rank != 3 || erased is int[]) throw new Exception("shape");
v[7] = -12;
if (m[1,1,1] != -12 || Array.TryGetFlatView<float>(erased) != null ||
    Array.TryGetFlatView<uint>(erased) != null || !(erased is uint[,,])) throw new Exception("identity");
Array alias = v;
if (object.ReferenceEquals(erased,alias) || !object.ReferenceEquals(v, Array.TryGetFlatView<int>(alias))) throw new Exception("ref");
var u = Array.TryGetFlatView<int>(erased);
if (object.ReferenceEquals(u,v)) throw new Exception("two");
m[0,0,0] = 155;
if (u[0]!=155 || v[0]!=155) throw new Exception("storage");
var z = Create.Make();
if (z[2]!=173 || z[0]!=129) throw new Exception("lifetime");
var signed = new sbyte[1,2];
signed[0,0]=-128;
Array src = signed;
var bytes = Array.TryGetFlatView<sbyte>(src);
if (bytes[0]!=-128 || Array.TryGetFlatView<byte>(src)!=null || !(src is byte[,])) throw new Exception("signed");
var shared = new byte[2,4];
Array a = shared;
var linear = Array.TryGetFlatView<byte>(a);
linear.AsSpan().Fill(12);
if (shared[1,2]!=12) throw new Exception("span");
shared[1,1] = 99;
using var stream = new System.IO.MemoryStream(linear);
var contents = stream.ToArray();
if (contents[5]!=99 || contents[0]!=12) throw new Exception("stream");
nint ptr = Marshal.AllocHGlobal(8);
try { Marshal.Copy(linear,0,ptr,8); if (Marshal.ReadByte(ptr,5)!=99) throw new Exception("marshal"); }
finally { Marshal.FreeHGlobal(ptr); }
Console.WriteLine("vector views passed");
static class Create
{
    public static int[] Make()
    {
        var a = new int[1,1,3,1];
        a[0,0,0,0] = 129;
        a[0,0,2,0] = 173;
        return Array.TryGetFlatView<int>(a);
    }
}"#,
        "vector views passed\n",
    );
    profiles(
        r#"using System;
using System.Threading.Tasks;
var matrix = new byte[2,2,2];
matrix[0,1,0] = 40;
var view = Array.TryGetFlatView<byte>(matrix);
var worker = await Task.Run(() => {
    view[2] += 1;
    matrix[1,1,1] = 77;
    return view[7] + matrix[0,1,0];
});
if (worker != 118 || view[7] != 77 || matrix[0,1,0] != 41) throw new Exception("worker");
Console.WriteLine("worker views passed");"#,
        "worker views passed\n",
    );
}

#[test]
fn flat_views_keep_struct_identity_and_backing_storage() {
    profiles(
        r#"using System;
using System.Numerics;
var source = new Complex[2,2] {{Complex.One,Complex.ImaginaryOne},{new Complex(-3,4),new Complex(5,-6)}};
var vector = Array.TryGetFlatView<Complex>(source);
if (vector.Length != 4 || Array.TryGetFlatView<Other>(source) != null)
    throw new Exception("nominal type");
if (!object.ReferenceEquals(vector,Array.TryGetFlatView<Complex>(vector)))
    throw new Exception("vector header");
vector[2] = new Complex(7,9);
var entry = new Holder { Values = vector };
if (source[1,0].Real != 7 || entry.Values[2].Imaginary != 9)
    throw new Exception("view write");
source[0,1] = new Complex(42,13);
var pairs = new (float,float)[1,2] {{(1.0f,2.0f),(3.0f,4.0f)}};
var lanes = Array.TryGetFlatView<(float,float)>(pairs);
lanes[1] = (-8.0f,6.0f);
if (pairs[0,1].Item2 != 6.0f || pairs[0,1].Item1 != -8.0f)
    throw new Exception("tuple alias");
var retained = Holder.Make();
for (int i=0;i<64;i++) { var junk = new Complex[64]; }
Console.WriteLine(entry.Values[1].Real);
Console.WriteLine(retained[1].Imaginary);
struct Other { public double X; public double Y; }
class Holder {
    public Complex[] Values;
    public static Complex[] Make() {
        var a = new Complex[1,2] {{Complex.Zero,new Complex(0,11)}};
        return Array.TryGetFlatView<Complex>(a);
    }
}
"#,
        "42\n11\n",
    );
    let rejected = invoke(
        r#"using System;
var a = new WithReference[2,2];
var flat = Array.TryGetFlatView<WithReference>(a);
struct WithReference { public string Label; }"#,
        "check",
        false,
    );
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("FlatArrayView"));
}

#[test]
fn higher_rank_array_shape_identity_and_lifetime() {
    let dimensions = vec!["1"; 32].join(",");
    let indices = vec!["0"; 32].join(",");
    profiles(
        &format!(
            "using System; var a=new int[{dimensions}]; a[{indices}]=123; Console.WriteLine(a.Rank+a[{indices}]);"
        ),
        "155\n",
    );
    let over = invoke(&format!("var a=new int[{dimensions},1];"), "check", false);
    assert!(
        !over.status.success()
            && String::from_utf8_lossy(&over.stderr).contains("between 2 and 32")
    );
    profiles(
        include_str!("compatibility/match/rectangular_ranks.csxx"),
        "3:4:0\n14:9:8\n3:42\nxy:3:2\nkept1\n",
    );
    profiles(
        r#"using System;
using System.Threading.Tasks;

var a = new byte[1,1,1,3];
a[0,0,0,2] = 12;
int cols = await Task.Run(() => { a[0,0,0,2] += 1; return a.GetLength(3); });
Console.WriteLine(cols + ":" + a[0,0,0,2]);
var result = await Factory.Cells();
for (int i=0;i<32;i++) { string temp = "gc" + i; }
Console.WriteLine(result.Rank + ":" + result.GetLength(2) + ":" + result[1,0,2].Label);
struct Cell { public string Label; }
static class Factory
{
    public static async Task<Cell[,,]> Cells()
    {
        var cells = new Cell[2,1,3];
        cells[1,0,2].Label = "in" + await Task.Run(() => 33);
        return cells;
    }
}"#,
        "3:13\n3:3:in33\n",
    );
}

#[test]
fn higher_rank_arrays_check_coordinates_and_operand_order() {
    profiles(
        r#"using System;
int bad = 0;
var a = new int[1,2,3];
try { a[0,1,3] = 10; } catch (IndexOutOfRangeException) { bad++; }
try { a[0,-1,2] = 10; } catch (IndexOutOfRangeException) { bad++; }
try { a[1,0,0] = 10; } catch (IndexOutOfRangeException) { bad++; }
try { a[0,2,0] = 10; } catch (IndexOutOfRangeException) { bad++; }
try { a.GetLength(3); } catch (IndexOutOfRangeException) { bad++; }
long n = 4294967296L;
try { a[0,0,n] = 10; } catch (IndexOutOfRangeException) { bad++; }
int neg = -1;
try { var b = new int[0,neg,3]; } catch (OverflowException) { bad++; }
try { var c = new int[65536,65536,3]; } catch (OverflowException) { bad++; }
var z = new byte[100,200,0,1];
try { z[0,0,0,0] = 1; } catch (IndexOutOfRangeException) { bad++; }
Console.WriteLine(bad);
var events = new Log();
try { a[events.Record(1), events.Record(2), events.Record(3)] = events.Record(4); }
catch (IndexOutOfRangeException) { Console.WriteLine(events.Trace); }
try { a[events.Record(5), events.Record(6), events.Record(7)] += events.Record(8); }
catch (IndexOutOfRangeException) { Console.WriteLine(events.Trace); }
class Log
{
    public int Trace;
    public int Record(int n) { Trace=Trace*10+n; return n; }
}"#,
        "9\n1234\n1234567\n",
    );
}

#[test]
fn checks_each_axis_before_flattening() {
    for (src, reason) in [
        (
            "int[,] a = new int[2,2]; a[0,2] = 7;",
            "array index out of bounds",
        ),
        (
            "int[,] a = new int[2,2]; a[1,-1] = 7;",
            "array index out of bounds",
        ),
        (
            "int[,] a = new int[0,3]; var x = a.GetLength(2);",
            "array dimension out of bounds",
        ),
        ("int[,] a = new int[50000,50000];", "array length overflow"),
        ("int[,] a = null; var x = a[0,0];", "null array reference"),
    ] {
        let out = invoke(src, "run", false);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(reason),
            "{src}: {err}"
        );
    }
}

#[test]
fn property_patterns_match_nested_extended_and_cached_reference_examples() {
    profiles(
        include_str!("compatibility/match/property_pattern.csxx"),
        "True\nTrue\nFalse\nTrue\nTrue\nFalse\nTrue\nTrue\nFalse\nTrue\nFalse\npaid\nguest\nabsent\nmatched\nTrue\n1\n",
    );
    profiles(
        include_str!("compatibility/match/property_pattern_getter.csxx"),
        "True\n1\nTrue\n2\npositive\n3\nTrue\n3\nTrue\n4\nTrue\n5\n",
    );
    profiles(
        include_str!("compatibility/match/property_pattern_guards.csxx"),
        "saved\n1\nsaved\n2\nTrue\n3\nupdated\n4\noriginal\n5\n0\n",
    );
}

#[test]
fn cached_property_values_survive_a_suspending_guard_and_reset_in_loops() {
    profiles(
        include_str!("compatibility/match/property_pattern_async.csxx"),
        "1-cached\n2-cached\n3-cached\n4-cached\n4\nTrue\n5\n",
    );
}

#[test]
fn property_patterns_guard_each_access_without_calling_user_equality() {
    profiles(
        r#"using System;
using System.Linq;
Node empty = null;
var node = new Node(1, null);
var rows = new[] { node, empty, new Node(2, node) };
int index = 0;
Console.WriteLine(empty is null && node is not null && rows[2] is { Child: not null });
Console.WriteLine(rows[index++] is { Child: null } or { Id: 99 });
Console.WriteLine(index);
Console.WriteLine(empty is { Fault: > 0 });
Console.WriteLine(node is { Child.Fault: > 0 });
Console.WriteLine(node is { Id: 0, Fault: > 0 });
Console.WriteLine(node is { Child: null } or { Fault: > 0 });
Console.WriteLine(node is { Fault: _ });
Console.WriteLine(rows.Where(row => row is { Child.Id: 1 }).Count());
try { Console.WriteLine(node is { Fault: > 0 }); }
catch (InvalidOperationException) { Console.WriteLine("caught"); }
sealed record Node(int Id, Node? Child)
{
    public int Fault => Crash();
    private int Crash() { throw new InvalidOperationException("getter"); }
    public bool Equals(Node? other) { throw new InvalidOperationException("equality"); }
    public override int GetHashCode() => Id;
}"#,
        "True\nTrue\n1\nFalse\nFalse\nFalse\nTrue\nTrue\n1\ncaught\n",
    );
}

#[test]
fn relational_null_patterns_do_not_become_identity_checks() {
    for (src, operator) in [
        (
            include_str!("compatibility/reject/property_pattern_relational_null.csxx"),
            ">",
        ),
        (
            include_str!("compatibility/reject/scalar_pattern_relational_null.csxx"),
            "<",
        ),
        (
            "Row x = null; switch (x) { case <= null: break; } record Row();",
            "<=",
        ),
        (
            "string[] x = null; var ok = x switch { >= null => true, _ => false };",
            ">=",
        ),
    ] {
        let out = invoke(src, "check", false);
        let err = String::from_utf8_lossy(&out.stderr);
        let expected =
            format!("error CSXX2007: cannot use '{operator} null' in a relational pattern");
        assert!(
            !out.status.success() && err.contains(&expected),
            "{src}: {err}"
        );
    }
}

#[test]
fn nested_switches_share_long_paths_without_deep_binding_chains() {
    let path = format!("{}Id", "Next.".repeat(55));
    let mut expr = "7".to_owned();
    for _ in 0..3 {
        expr = format!("node switch {{ {{ {path}: 0 }} or {{ {path}: 1 }} => {expr}, _ => 0 }}");
    }
    let source = format!(
        "using System;
        Node node = null;
        for (int round = 0; round < 2; round++)
        {{
            int yes = {expr};
            Console.WriteLine(yes);
            node = new Node(1, null);
            for (int i = 0; i < 55; i++) node = new Node(0, node);
        }}
        record Node(int Id, Node Next);"
    );
    profiles(&source, "0\n7\n");
}

#[test]
fn nested_property_clauses_accept_the_full_member_limit() {
    let mut clause = "{ Id: > 0 }".to_owned();
    let tail = ", Id: > 0".repeat(63);
    for _ in 0..4 {
        clause = format!("{{ Child: {clause}{tail} }}");
    }
    let out = invoke(
        &format!("Row x = null; bool ok = x is {clause}; record Row(int Id, Row Child);"),
        "check",
        false,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn pattern_diagnostics_check_member_access_and_binding_scopes() {
    for (src, expected) in [
        (
            include_str!("compatibility/reject/property_pattern_missing.csxx"),
            ":2:23: error CSXX2017: 'Row' has no field or property 'Unknown'",
        ),
        (
            include_str!("compatibility/reject/property_pattern_private.csxx"),
            ":2:23: error CSXX2017: 'Row.Secret' is private",
        ),
        (
            include_str!("compatibility/reject/property_pattern_mismatch.csxx"),
            ":2:27: error CSXX2003",
        ),
        (
            include_str!("compatibility/reject/pattern_arm_scope.csxx"),
            "CSXX2005",
        ),
        (
            include_str!("compatibility/reject/pattern_duplicate_binding.csxx"),
            "CSXX2002",
        ),
        (
            include_str!("compatibility/reject/pattern_or_binding.csxx"),
            "CSXX1003",
        ),
        (
            include_str!("compatibility/reject/pattern_unassigned.csxx"),
            "CSXX2021",
        ),
        (
            include_str!("compatibility/reject/pattern_subsumed.csxx"),
            "unreachable switch arm",
        ),
        (
            "var x = new Row(3) is Wrong { Id: 3 }; record Row(int Id); record Wrong(int Id);",
            "must match the static input type",
        ),
        (
            "var x = new Row(3) is Row? r; record Row(int Id);",
            "use a non-nullable type",
        ),
        (
            "var r = new Row(1,2); switch(r) { case Row(_): break; } record Row(int X, int Y);",
            "expects 2 positional patterns, got 1",
        ),
        (
            "var x = new Row(3) is (var a,var b); record Row(int Id);",
            "expects 1 positional patterns, got 2",
        ),
        (
            "var x = new Row(1,2) is Row(Y: var a, X: var b); record Row(int X, int Y);",
            "name 'Y' does not match Deconstruct parameter 'X' at position 1",
        ),
        (
            "var x = new Row(1,2) is (X: _, X: > 0); record struct Row(int X, int Y);",
            "name 'X' does not match Deconstruct parameter 'Y' at position 2",
        ),
        (
            "var x = new Row(1) is (id: var a); record Row(int Id);",
            "name 'id' does not match Deconstruct parameter 'Id' at position 1",
        ),
        (
            "var x = new Row(1,2) is Row(X.Id: 1, Y: 2); record Row(int X, int Y);",
            "expected a simple parameter name",
        ),
        (
            "var x = new Row(1,2) switch { (1,2)=>1, (X: 1,Y: 2)=>2, _=>0 }; record Row(int X, int Y);",
            "duplicate switch arm",
        ),
        (
            "var x = new Row() is (var a,var b); class Row {}",
            "positional patterns require a positional record",
        ),
        (
            "var x = new Row(3) is { Id: not var n }; record Row(int Id);",
            "nested 'not'",
        ),
        (
            "var x = new Row(3) switch { { Id: 1 }=>1, {Id:1}=>2, _=>0 }; record Row(int Id);",
            "duplicate switch arm",
        ),
        (
            "var x = new Row(3) switch { var n=>1, _=>0 }; record Row(int Id);",
            "unreachable switch arm",
        ),
        (
            "Row r = null; switch (r) {case {Id: var n}: break; case {Id: 1}: break;} record Row(int Id);",
            "unreachable switch label",
        ),
        (
            "Row r = null; switch (r) {case {Id: var n}: break;} System.Console.WriteLine(n); record Row(int Id);",
            "unknown local 'n'",
        ),
        (
            "Row r = null; if (r is { Id: var n } || n == 0) {} record Row(int Id);",
            "use of unassigned variable 'n'",
        ),
        (
            "var r = new Row(1,2); if (r is { Id: var n, Amount: 0 }) {} System.Console.WriteLine(n); record struct Row(int Id,int Amount);",
            "use of unassigned variable 'n'",
        ),
        (
            "int i=2; while (i-- is var n && n>0) {} System.Console.WriteLine(n);",
            "unknown local 'n'",
        ),
        (
            "var x = new Row(3) is { Id: [3] }; record Row(int Id);",
            "list patterns are unsupported",
        ),
        (
            "var x = new Row(3) is { 3 }; record Row(int Id);",
            "member name and ':'",
        ),
        (
            "var x = new Row(3) is { Id[0]: 3 }; record Row(int Id);",
            "requires a field or property name",
        ),
        (
            "var x = new Row(3) is { Id.Missing: 3 }; record Row(int Id);",
            "has no field 'Missing'",
        ),
        (
            "var x = new Row(3) is { Id: null }; record Row(int Id);",
            "cannot convert 'null' to 'int'",
        ),
        (
            "Row row; var ok = row is { Id: _ }; record Row(int Id);",
            "CSXX2021",
        ),
    ] {
        let out = invoke(src, "check", false);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains(expected) && !err.contains("#input"),
            "{src}: {err}"
        );
    }
    let members = "Id: 1, ".repeat(65);
    let out = invoke(
        &format!("var yes = new Row(1) is {{ {members} }}; record Row(int Id);"),
        "check",
        false,
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && err.contains("64 members"), "{err}");
    let path = "Child.".repeat(64);
    let out = invoke(
        &format!("Row x = null; bool ok = x is {{ {path}Id: 1 }}; record Row(int Id, Row Child);"),
        "check",
        false,
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && err.contains("64 distinct member paths"),
        "{err}"
    );
}

#[test]
fn successful_matches_publish_typed_positional_and_property_variables() {
    profiles(
        include_str!("compatibility/match/pattern_bindings.csxx"),
        "bulk 8 8\nbulk\n4\nunnamed\nunit\n4\nTrue\nFalse\nFalse\n4\n4\n1\n",
    );
    profiles(
        include_str!("compatibility/match/pattern_positional.csxx"),
        "4\n-2\n0\nTrue\nTrue\n14\n8\nFalse\n2\n10\n4\n4\n4\n",
    );
}

#[test]
fn unguarded_switch_labels_support_positional_bindings_and_discards() {
    profiles(
        r#"using System;
foreach (var r in new[] {new P(1,2), null})
{
    switch (r)
    {
        case P(var x, var y): Console.WriteLine(x + y); break;
        default: Console.WriteLine("none"); break;
    }
    switch (r)
    {
        case P(_, _): Console.WriteLine("pair"); break;
        default: Console.WriteLine("missing"); break;
    }
}
switch (new S(4,5))
{
    case S(X: var x, Y: var y): Console.WriteLine(x * y); break;
}
switch (new Wrapper(new P(6,7), 8))
{
    case Wrapper((_, _), _): Console.WriteLine("nested"); break;
}
record P(int X, int Y);
record struct S(int X, int Y);
record Wrapper(P Pair, int Count);"#,
        "3\npair\nnone\nmissing\n20\nnested\n",
    );
}

#[test]
fn pattern_bindings_survive_suspension_and_use_per_iteration_closure_cells() {
    profiles(
        include_str!("compatibility/match/pattern_guard_bindings.csxx"),
        "v1:v1\nv2:v2\nv3:v3\n3\nv4\n4\n",
    );
    profiles(
        include_str!("compatibility/match/pattern_capture.csxx"),
        "row-0\nrow-1\nrow-2\n2\n4\n3\n18\n18\n",
    );
    profiles(
        r#"using System;
using System.Threading.Tasks;
var actions = new Func<int>[3];
int i = 0;
while (i < 3 && new Point(i++) is { Value: var id } && await Gate.Check(id))
{
    actions[id] = () => ++id;
    Console.WriteLine(await Task.Run(() => id));
}
Console.WriteLine(actions[2]());
Console.WriteLine(actions[0]());
Console.WriteLine(actions[1]());
Console.WriteLine(actions[0]());
record Point(int Value);
static class Gate
{
    public static async Task<bool> Check(int i)
    {
        await Task.Delay(1);
        return i >= 0;
    }
}"#,
        "0\n1\n2\n3\n1\n2\n2\n",
    );
}

#[test]
fn typed_tests_use_the_static_type_and_match_only_non_null_values() {
    profiles(
        r#"using System;
Point p = new Point(3);
Console.WriteLine(p is Point);
Console.WriteLine(p is not Point);
Console.WriteLine(p is { X: int });
string s = null;
Console.WriteLine(s is string);
Console.WriteLine(s is var value && value == null);
int i = 3;
while (i-- is var current && current > 0) Console.WriteLine(current);
record Point(int X);"#,
        "True\nFalse\nTrue\nFalse\nTrue\n3\n2\n1\n",
    );
}

#[test]
fn qualified_type_tests_keep_enum_and_constant_patterns_around_short_circuiting() {
    profiles(
        include_str!("compatibility/match/qualified_patterns.csxx"),
        "True\nTrue\nTrue\nFalse\nTrue\nTrue\n1\nTrue\nTrue\nTrue\nFalse\nTrue\nTrue\nTrue\nTrue\n",
    );
}

#[test]
fn class_and_interface_patterns_narrow_the_same_object_in_guards_and_captures() {
    profiles(
        include_str!("compatibility/match/reference_patterns.csxx"),
        "True\n8\n8\nTrue\n8\n8\nFalse\n0\nTrue\n2\nFalse\n9\n3\nFalse\n0\n-1\n4\n8\n0\n42\n-1\n-1\n9\n",
    );
}
