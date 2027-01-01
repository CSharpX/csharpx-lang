"""Compile isolated CSharpX feature probes and print the first diagnostic.

Intended for the developer porting a feature from the experimental branch
or adding support to another compiler build. Never executes the probes.
"""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile


CASES = {
    "array_reference": (
        "using System; Array a = new float[2, 3]; float[,] x = (float[,])a; "
        "Console.WriteLine(a.Rank + a.GetLength(1) + x.Length);"
    ),
    "array_rank_three": (
        "using System; float[,,] a = new float[2, 0, 4]; Console.WriteLine(a.GetLength(2));"
    ),
    "boxed_equals": (
        "using System; object o = new Box(); Console.WriteLine(o.Equals(o)); "
        "sealed class Box { public override bool Equals(object obj) => obj is Box; "
        "public override int GetHashCode() => 1; }"
    ),
    "ilist_interface": (
        "using System; using System.Collections.Generic; "
        "IList<int> a = new int[] { 1,2 }; IList<int> b = new List<int>() { 3,4 }; "
        "Console.WriteLine(a.Count+b[1]);"
    ),
    "wide_array": (
        "using System; long n = 3L; ulong col = 1UL; uint row = 2u; "
        "int[] a = new int[n]; int[,] b = new int[row+1u,n]; "
        "a[col]=7; b[row,col]=a[n-2L]+1; Console.WriteLine(b[2L,1u]);"
    ),
    "outer_method_group": (
        "using System; Console.WriteLine(Outer.Inner.Invoke()); "
        "static class Outer { static int Square(int x) => x*x; public static class Inner { "
        "static int Apply(Func<int,int> callback) => callback(7); public static int Invoke() => Apply(Square); } }"
    ),
    "iterator_receiver": (
        "using System.Collections.Generic; var it = C.Read(new C()); it.MoveNext(); it.Dispose(); "
        "class C { public int Count() => 7; public static IEnumerator<int> Read(C cursor) { "
        "var copy = cursor; yield return copy.Count(); } }"
    ),
    "gpu_private_address": (
        "static void Write(int* p) { *p = threadIdx.x; } "
        "public static void Run(int* y) { int x=0; Write(&x); y[threadIdx.x]=x; }"
    ),
    "gpu_matrix_layout": (
        "public static void Left(float* a, float* b, float* c, int m, int k, int n) "
        "=> TileMatmulLeftT(a,b,c,m,k,n); "
        "public static void Both(float* a, float* b, float* c, int m, int k, int n, int u, int v) "
        "=> TileBatchMatmulBothT(a,b,c,m,k,n,u,v);"
    ),
    "gpu_tile_helper": (
        "static float Square(float x) => x*x; "
        "static float Shift(float x, float b) { float v=x+b; return Square(TileRelu(v)); } "
        "public static void Run(float* x, float* y, float b, int n) { TileStore(y,Shift(TileLoad(x),b),n); }"
    ),
    "gpu_integer": (
        "public static void Run(uint* x, uint* y) { int i=threadIdx.x; "
        "uint a=__brev(x[i]); y[i]=__funnelshift_rc(a,x[i],(uint)__popc(a)); }"
    ),
    "gpu_packed_dot": (
        "public static void Run(int* x, int* y) { int i=threadIdx.x; "
        "y[i]=__dp4a(x[i],y[i],__dp2a_hi(x[i],y[i],__mulhi(x[i],y[i]))); }"
    ),
    "gpu_warp_match": (
        "public static void Run(uint* keys, uint* groups) { int i=threadIdx.x; int pred=0; "
        "uint mask=__activemask(); uint any=__match_any_sync(mask,keys[i]); "
        "uint all=__match_all_sync(mask,keys[i],&pred); groups[i]=pred==1 ? all : any; }"
    ),
    "gpu_warp_reduce": (
        "static int Total(uint mask) => __reduce_add_sync(mask,threadIdx.x); "
        "public static void Run(int* y) { uint m=__activemask(); y[threadIdx.x]=Total(m); }"
    ),
    "nested_access": (
        "var x = new Tensor<int>(); System.Console.WriteLine(x.Read(17)); "
        "class Tensor<T> { private class Storage { public T Item; } "
        "public T Read(T value) { var cell = new Storage(); cell.Item = value; return cell.Item; } }"
    ),
    "gpu_private_record": (
        "private struct Cursor { public int offset; } "
        "public static void Read(int* x) { Cursor c = default; c.offset = threadIdx.x; x[c.offset] = c.offset; }"
    ),
    "nullable_tuple": (
        "(int,int)? p = (1,2); (long H,long W)? q = p; "
        "System.Console.WriteLine(Conv.Area((3,4), stride: (1,2)) + (q ?? (0,0)).Item1); "
        "static class Conv { public static long Area((long H,long W) k, (long,long)? stride = null) "
        "=> stride == (1,2) ? k.W * k.H : -1L; }"
    ),
    "named_tuple": (
        "var pair = Top.Select(42); var (x, i) = pair; System.Console.WriteLine(pair.values + i); "
        "static class Top { public static (int values, long indexes) Select(int x) => (x, 0L); }"
    ),
    "generic_owner": (
        "var x = new Outer<int>.Inner(2); System.Console.WriteLine(x.Value); "
        "class Outer<T> { public class Inner { public T Value; public Inner(T value) { Value = value; } } }"
    ),
    "ref_extension": (
        "int x = 1; x.Increment(); System.Console.WriteLine(x); "
        "static class E { public static void Increment(this ref int value) { value += 1; } }"
    ),
    "managed_tls": (
        "static class Scope { [System.ThreadStatic] static Frame current; } class Frame {}"
    ),
    "using_alias": (
        "using T = torch.Tensor; T x = new T(); static class torch { public class Tensor {} }"
    ),
    "native_delegate": (
        "using System; using System.Runtime.InteropServices; "
        "HostFn done = Done; nint ptr = Marshal.GetFunctionPointerForDelegate(done); GC.KeepAlive(done); "
        "static void Done(nint p) {} delegate void HostFn(nint p);"
    ),
    "delegate_callback": (
        "using System; using System.Runtime.InteropServices; "
        "Action<nint> done = Done; nint ptr = Marshal.GetFunctionPointerForDelegate(done); "
        "static void Done(nint p) {}"
    ),
    "gpu_mixed": (
        "public static void Convert<T,U>(T* x, U* y) where T : unmanaged where U : unmanaged "
        "{ int i = threadIdx.x; y[i] = (U)x[i]; }"
    ),
    "gpu_helper": (
        "public static void Store(float* x) { Fill<float>(x, 1.0f); } "
        "private static void Fill<T>(T* x, T value) where T : unmanaged { x[threadIdx.x] = value; }"
    ),
    "gpu_overload": (
        "public static void Store(int* x) { x[threadIdx.x] = Id(1); } "
        "private static int Id(int a) => a; private static float Id(float a) => a;"
    ),
    "gpu_struct": (
        "public struct Tile { public int offset; public int stride; } "
        "public static void Visit(int* x, Tile info) { x[info.offset + info.stride * threadIdx.x] = 1; }"
    ),
    "stack_pointer": (
        "unsafe { nint* outputs = stackalloc nint[3]; ulong* sizes = stackalloc ulong[3]; "
        "int value = 4; outputs[0] = (nint)(&value); sizes[0] = 4UL; }"
    ),
    "optional_tie": (
        "System.Console.WriteLine(X.Sum(0)); enum E : sbyte { A } "
        "static class X { public static int Sum(E? type = null) => 1; "
        "public static int Sum(long dim, bool keepdim = false) => 2; }"
    ),
    "array_pattern": (
        "var x = new float[] { 4.0f }; System.Console.WriteLine(x.First()); "
        "static class E { public static float First<T>(this T[] data) { "
        "if (data is float[] f) return f[0]; return 0.0f; } }"
    ),
    "inherited_operator": (
        "var p = new Parameter(); Tensor y = p * p; class Parameter : Tensor {} "
        "class Tensor { public static Tensor operator *(Tensor a, Tensor b) => a; }"
    ),
    "generic_extension": (
        "using Model; Linear layer = new Linear().cuda(); "
        "namespace Model { public class Module {} public class Linear : Module {} "
        "public static class Move { public static T cuda<T>(this T module, int deviceIndex = -1) "
        "where T : Module => module; } }"
    ),
    "type_equality": (
        "System.Console.WriteLine(X.IsFloat<float>() && !X.IsFloat<int>()); "
        "static class X { public static bool IsFloat<T>() => typeof(T) == typeof(float); }"
    ),
    "value_pattern": (
        "static class X { public static T Read<T>(float x) where T : struct { "
        'if (x is T value) return value; throw new System.Exception("wrong type"); } }'
    ),
    "unmanaged": (
        "unsafe { int n = 5; System.Console.WriteLine(X.Read<int>(&n)); } "
        "static unsafe class X { public static T Read<T>(T* p) where T : unmanaged => p[0]; }"
    ),
    "nested": "static class torch { public static class nn { public static int Linear() => 1; } }",
    "nullable_dtype": (
        "using static torch; System.Console.WriteLine(Kind()); "
        "static class torch { public enum ScalarType : sbyte { Float16 = 5, Float32 } "
        "public static ScalarType Kind(ScalarType? dtype = null) => dtype ?? ScalarType.Float32; }"
    ),
    "nested_enum": (
        "using static torch; using static torch.ScalarType; "
        "ScalarType dtype = Float16; unsafe { System.Console.WriteLine(sizeof(torch.ScalarType)); } "
        "static class torch { public enum ScalarType : sbyte { Float16 = 5, Float32, BFloat16 = 15 } }"
    ),
    "address_field": (
        "unsafe { P p = default; int i = 1; int* x = &p.grid[i++]; *x = 7; "
        "System.Console.WriteLine(p.grid[1]); } "
        "unsafe struct P { public fixed int grid[3]; }"
    ),
    "visit_fields": (
        'new Child().Visit(); class Root { [CSharpX.VisitFields("Collect")] public virtual void Visit() {} '
        'protected void Collect(string name, Root value) {} } class Child : Root { Root first = new Root(); }'
    ),
    "nested_module": (
        "using static torch; nn.Module<int,int> m = new Layer(); System.Console.WriteLine(m.call(20)); "
        "class Layer : nn.Module<int,int> { public override int forward(int x) => x + 1; } "
        "static class torch { public static class nn { public abstract class Module {} "
        "public abstract class Module<A,B> : Module { public abstract B forward(A x); "
        "public B call(A x) => forward(x); } } }"
    ),
    "nested_instance": (
        "using static torch; torch.Tensor x = new Tensor(); System.Console.WriteLine(x.length); "
        "static partial class torch { public sealed partial class Tensor { public int length = 1; } }"
    ),
    "operator": ("public class Tensor { public static Tensor operator +(Tensor a, Tensor b) => a; "
                 "public static Tensor Add(Tensor a, Tensor b) => a + b; }"),
    "pointer_assignment": (
        "unsafe { int a = 4; int b = 7; int* p; if (args.Length == 0) p = &a; else p = &b; "
        "*p += 1; System.Console.WriteLine(*p); }"
    ),
    "pointer_projection": (
        "unsafe { int n=23; nint* slots=stackalloc nint[1]; slots[0]=(nint)(&n); "
        "*(int*)slots[0]+=5; System.Console.WriteLine(n); }"
    ),
    "product_index": (
        "int[] a = new int[8]; int b=2; int pitch=3; a[b * pitch]=17; "
        "unsafe { int* p=&pitch; System.Console.WriteLine(a[b * *p]); }"
    ),
    "pointer_call_target": (
        "unsafe { int n=23; *Pick(&n)+=5; System.Console.WriteLine(n); } "
        "unsafe int* Pick(int* p) => p;"
    ),
    "jagged_shapes": (
        "long[][] dims = new long[2][]; dims[0] = [3,1]; dims[1] = [1,4]; "
        "System.Console.WriteLine(Axes(dims)); System.Console.WriteLine(Axes([[3,1],[1,4]])); "
        "int Axes(params long[][] sizes) => sizes[0].Length;"
    ),
    "struct_foreach": (
        "foreach (var i in new Items()) System.Console.WriteLine(i); "
        "struct Items { public Items GetEnumerator() => this; int n; "
        "public bool MoveNext() => ++n <= 3; public int Current => n; }"
    ),
    "shape_conversion": (
        "Size x=(2,3); System.Console.WriteLine(x[1]); "
        "public struct Size { private long[] a; public Size(long[] data){a=data;} "
        "public long this[int i] => a[i]; public static implicit operator Size((long a,long b) dims) "
        "=> new Size(new long[]{dims.a,dims.b}); }"
    ),
    "struct_indexer": (
        "var sizes = new Size[2]; sizes[1][0] += 3; System.Console.WriteLine(sizes[1][0L]); "
        "public struct Size { long n; public long this[int i] { get => n; set => n = value; } "
        "public long this[long i] => n; }"
    ),
    "indexer": (
        "var t = new Tensor(); t[1] = 2; t[1, 2] += 3; System.Console.WriteLine(t[1, 2, 3]); "
        "public class Tensor { int n; public int this[params long[] i] { get => n; set => n = value; } }"
    ),
    "half": "public class Tensor { public System.Half[] Values; }",
    "nested_outer": (
        "static class Outer { private const int Flag = 4; private static int Add(int x) => x + Flag; "
        "public class Inner { public int Read() => Add(Flag); } }"
    ),
    "generic_cast": (
        "using System; Console.WriteLine(new Reader().Value((Half)3.0f)); class Reader { public T Get<T>(T x) => x; "
        "public float Value(Half x) => (float)this.Get<Half>(x); }"
    ),
    "static_constant": (
        "using static Cuda; System.Console.WriteLine(cudaSuccess); "
        "static class Cuda { public const int cudaSuccess = 0; }"
    ),
    "thread_static": "static class X { [System.ThreadStatic] static int state; }",
    "imported_receiver": (
        "using static API; System.Console.WriteLine(CPU.Read()); "
        "static class API { public static Device CPU => new Device(); } "
        "class Device { public int Read() => 1; }"
    ),
    "gpu_stack": (
        "public static void Scratch(int* p) { int* local = stackalloc int[2]; "
        "local[0] = threadIdx.x; p[threadIdx.x] = Read(local); } "
        "static int Read(int* p) => p[0];"
    ),
    "gpu_address": "public static void Increment(int* p,int i) { atomicAdd(&p[i],1); }",
    "gpu_bool": "public static void Select(int* p,bool b) { p[0] = b ? 1 : 0; }",
    "gpu_tile_bool": (
        "public static void SelectTile(float* x,float* y,bool first,int n) { "
        "float a=TileLoad(x); TileStore(y,!first ? -a : a,n); }"
    ),
    "gpu_double": "public static void Scale(double* x, double a) { x[0] *= a; }",
    "gpu_generic": "public static void Copy<T>(T* p,T* q) where T : unmanaged { p[0] = q[0]; }",
}


def probe(compiler, directory, name, body, backend):
    source = directory / f"{name}.csxx"
    if name.startswith("gpu_"):
        text = "static unsafe class Kernels {\n    " + body + "\n}\n"
        args = ["gpu", "check", "--backend", backend]
    else:
        prefix = "" if body.startswith("using ") else "System.Console.WriteLine(0);\n"
        text = prefix + body + "\n"
        args = ["check"]
    source.write_text(text, encoding="utf-8")
    result = subprocess.run([compiler, *args, source], capture_output=True, text=True, timeout=30)
    diagnostic = (result.stderr or result.stdout).replace(str(source), source.name).strip()
    return {"case": name, "source": text, "ok": result.returncode == 0, "diagnostic": diagnostic}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", help="Path to the csxx executable")
    parser.add_argument("--backend", default="nvidia", choices=("cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"))
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--require", action="append", choices=CASES, default=[])
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="csxx-probes-") as tmp:
        rows = [probe(args.compiler, Path(tmp), name, body, args.backend) for name, body in CASES.items()]
    if args.json:
        print(json.dumps(rows, indent=2, ensure_ascii=False))
    else:
        for row in rows:
            result = "OK" if row["ok"] else row["diagnostic"]
            print(f"{row['case']:<18} {result}")
    if any(row["case"] in args.require and not row["ok"] for row in rows):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
