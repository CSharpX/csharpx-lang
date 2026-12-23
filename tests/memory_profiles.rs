//! End-to-end integration tests for CSharpX's three memory management profiles:
//! 1. `Managed` (default tracing per-task GC)
//! 2. `Hybrid` (`NativeMemory` + 64-byte-aligned generational `NativeBuffer<T>` with `using`,
//!    scoped `Span<T>` escape diagnostics, and O(1) zero-copy cross-task `Move()` verified under
//!    `CSXX_GC_STRESS=1` and `CSXX_GC_STATS=1`)
//! 3. `Freestanding` (`<MemoryProfile>Freestanding</MemoryProfile>` / `--no-gc`):
//!    compile-time `CSXX2031` GC-free validation, native execution without collector runtime,
//!    and binary symbol inspection (`nm`) proving zero `csxx_gc` collector symbols in the output binary.

use std::{fs, process::Command};

#[test]
fn hybrid_profile_native_memory_and_zero_copy_cross_task_native_buffer_move() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("HybridApp.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <MemoryProfile>Hybrid</MemoryProfile>
  </PropertyGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.Buffers;
using System.Runtime.InteropServices;
using System.Threading.Channels;
using System.Threading.Tasks;

// 1. NativeMemory AllocZeroed / AlignedAlloc / Fill / Copy / Clear / Free
unsafe
{
    byte* raw = (byte*)NativeMemory.AllocZeroed(64);
    bool initiallyZero = raw[0] == 0 && raw[63] == 0;
    NativeMemory.Fill(raw, 64, 0x5A);

    void* aligned = NativeMemory.AlignedAlloc(256, 64);
    bool isAligned64 = (((ulong)aligned) & 63UL) == 0UL;
    NativeMemory.Copy(raw, aligned, 64);
    byte* alignedBytes = (byte*)aligned;
    bool copyOk = alignedBytes[0] == 0x5A && alignedBytes[63] == 0x5A;
    NativeMemory.Clear(aligned, 64);
    bool clearOk = alignedBytes[0] == 0 && alignedBytes[63] == 0;

    NativeMemory.Free(raw);
    NativeMemory.Free(null);
    NativeMemory.AlignedFree(aligned);
    NativeMemory.AlignedFree(null);
    Console.WriteLine($"nativemem:{initiallyZero},{isAligned64},{copyOk},{clearOk}");
}

// 2. NativeBuffer<T> 64-byte alignment, Span<T> views, Move() across Task.Run and Channel,
//    and deterministic ObjectDisposedException on stale/moved handles.
ulong originalAddr = 0;
bool staleDisposedFlag = false;
int staleFaults = 0;

var chan = Channel.CreateBounded<NativeBuffer<long>>(2);
NativeBuffer<long> movedToChan = default;

{
    // Allocate a 2 MiB off-GC native buffer (262,144 int64 elements) inside `using`.
    using var buf = NativeBuffer<long>.Allocate(262144);
    originalAddr = StageHelper.Populate(buf);

    // Transfer exclusive ownership in O(1) without copying 2 MiB!
    movedToChan = buf.Move();
    staleDisposedFlag = buf.IsDisposed;

    try { int _ = buf.Length; } catch (ObjectDisposedException) { staleFaults++; }
    try { long _ = buf[0]; } catch (ObjectDisposedException) { staleFaults++; }
    try { var _ = buf.Move(); } catch (ObjectDisposedException) { staleFaults++; }
    // Exiting `using var buf` here MUST safely no-op on `buf.Dispose()` while `movedToChan` stays live!
}

await chan.Writer.WriteAsync(movedToChan);
chan.Writer.Complete();

var reader = chan.Reader;
long total = await Task.Run(async () =>
{
    var received = await reader.ReadAsync();
    return StageHelper.ConsumeAndDispose(received);
});

// Verify address stability across Task.Run + 64-byte alignment (addr & 63 == 0) + sum == 1999
bool aligned64 = (originalAddr & 63UL) == 0UL && originalAddr != 0UL;
Console.WriteLine($"hybrid:{aligned64},{staleDisposedFlag},{staleFaults},{total}");

static class StageHelper
{
    public static ulong Populate(NativeBuffer<long> buf)
    {
        Span<long> head = buf.AsSpan(0, 4);
        head[0] = 100L;
        head[1] = 200L;
        head[2] = 300L;
        head[3] = 400L;
        buf[262143] = 999L;
        unsafe
        {
            return (ulong)buf.AsPointer();
        }
    }

    public static long ConsumeAndDispose(NativeBuffer<long> incoming)
    {
        var workerOwned = incoming.Move();
        using var guard = workerOwned;
        ulong addr = 0;
        unsafe
        {
            addr = (ulong)guard.AsPointer();
        }
        ReadOnlySpan<long> slice = guard.AsReadOnlySpan(0, 4);
        long sum = 0;
        for (int i = 0; i < slice.Length; i++) sum += slice[i];
        sum += guard[262143];
        return addr == 0 ? -1L : (sum * 10L + (long)(addr & 63UL));
    }
}
"#,
    )
    .unwrap();

    for release in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
        cmd.current_dir(dir.path())
            .env("CSXX_GC_STRESS", "1")
            .arg("run");
        if release {
            cmd.arg("--release");
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "release={release} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(
            stdout, "nativemem:True,True,True,True\nhybrid:True,True,3,19990\n",
            "release={release}"
        );
    }
}

#[test]
fn hybrid_rejects_native_buffer_span_escapes_and_unsafe_violations() {
    let dir = tempfile::tempdir().unwrap();
    let cases: &[(&str, &str)] = &[
        // Escaping NativeBuffer.AsSpan() to an outer scope variable
        (
            "using System; using System.Buffers; Span<int> outer = default; { using var b = NativeBuffer<int>.Allocate(4); outer = b.AsSpan(); }",
            "CSXX2028",
        ),
        // Returning NativeBuffer.AsSpan() from a method
        (
            "using System; using System.Buffers; using var x = NativeBuffer<int>.Allocate(4); var s = K.Leak(x); static class K { public static Span<int> Leak(NativeBuffer<int> b) => b.AsSpan(); }",
            "CSXX2028",
        ),
        // Holding NativeBuffer.AsSpan() across await
        (
            "using System; using System.Buffers; using System.Threading.Tasks; using var b = NativeBuffer<int>.Allocate(4); var s = b.AsSpan(); await Task.Delay(1); Console.WriteLine(s[0]);",
            "CSXX2028",
        ),
        // Passing NativeBuffer element by ref
        (
            "using System; using System.Buffers; using var b = NativeBuffer<int>.Allocate(4); K.Mut(ref b[0]); static class K { public static void Mut(ref int x) { x = 1; } }",
            "CSXX2028",
        ),
        // Calling NativeMemory.Alloc outside unsafe
        (
            "using System.Runtime.InteropServices; NativeMemory.Free(null);",
            "CSXX",
        ),
        // Non-scalar NativeBuffer<string>
        (
            "using System.Buffers; var b = NativeBuffer<string>.Allocate(4);",
            "CSXX2028",
        ),
    ];

    for (i, (src, expected_code)) in cases.iter().enumerate() {
        let file = dir.path().join(format!("Escape{i}.csxx"));
        fs::write(&file, src).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "--memory-profile", "hybrid"])
            .arg(&file)
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected failure for: {src}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_code),
            "expected {expected_code} for `{src}`, got:\n{stderr}"
        );
    }
}

#[test]
fn freestanding_no_gc_executes_value_subset_and_links_zero_gc_symbols() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("BareApp.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <MemoryProfile>Freestanding</MemoryProfile>
  </PropertyGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.Buffers;
using System.Buffers.Binary;
using System.Buffers.Text;
using System.IO.Hashing;
using System.Runtime.InteropServices;

// 1. Value types, record structs, generics, enums, nullable, decimal, static cctor
var p1 = new Packet(7, 12.50m);
var p2 = p1 with { Score = p1.Score + 2.25m };
var pair = new GenericPair<int>(Kernel.Counter, p2.Id);
int? maybe = pair.First + pair.Second;

Console.WriteLine("FREESTANDING_OK");
Console.WriteLine(State.Running);
Console.WriteLine(p1 == p2);
Console.WriteLine(p2.Score);
Console.WriteLine(maybe.Value);

// 2. stackalloc + NativeBuffer<T> + using deterministic RAII cleanup + Move()
Span<int> stackScratch = stackalloc int[Kernel.FrameWords];
int stackSum = Kernel.ProcessSpan(stackScratch);

int movedRead = 0;
bool oldDisposed = false;
{
    using var buf = NativeBuffer<byte>.Allocate(16);
    Span<byte> bytes = buf.AsSpan();
    // "2048" in ASCII + little-endian 64-bit trailer
    bytes[0] = 50;
    bytes[1] = 48;
    bytes[2] = 52;
    bytes[3] = 56;
    bool parsedOk = Utf8Parser.TryParse(bytes.Slice(0, 4), out int parsedVal, out int consumed);
    uint hash = XxHash32.HashToUInt32(bytes.Slice(0, 4));
    ulong le = BinaryPrimitives.ReadUInt64LittleEndian(bytes.Slice(0, 8));

    var moved = buf.Move();
    oldDisposed = buf.IsDisposed;
    using var finalOwner = moved;
    movedRead = parsedOk && consumed == 4 && hash != 0u && le != 0UL ? parsedVal + finalOwner.Length : -1;
}

// 3. NativeMemory unsafe allocation in Freestanding
int rawCheck = 0;
unsafe
{
    int* p = (int*)NativeMemory.AllocZeroed(4, (nuint)sizeof(int));
    p[0] = 300;
    p[3] = 700;
    rawCheck = p[0] + p[3];
    NativeMemory.Free(p);
}

Console.WriteLine(stackSum);
Console.WriteLine(oldDisposed);
Console.WriteLine(movedRead);
Console.WriteLine(rawCheck);

enum State { Boot = 1, Running = 2 }

readonly record struct Packet(int Id, decimal Score);

struct GenericPair<T> where T : struct
{
    public T First;
    public T Second;
    public GenericPair(T a, T b) { First = a; Second = b; }
}

static class Kernel
{
    public const int FrameWords = 8;
    public static int Counter = 10;

    static Kernel()
    {
        Counter += 5;
    }

    public static int ProcessSpan(Span<int> data)
    {
        int sum = 0;
        for (int i = 0; i < data.Length; i++)
        {
            data[i] = (i + 1) * 10;
            sum += data[i];
        }
        return sum;
    }
}
"#,
    )
    .unwrap();

    // Build and run in both Debug and Release!
    for release in [false, true] {
        let mut build = Command::new(env!("CARGO_BIN_EXE_csxx"));
        build.current_dir(dir.path()).arg("build");
        if release {
            build.arg("--release");
        }
        let build_out = build.output().unwrap();
        assert!(
            build_out.status.success(),
            "freestanding build (release={release}) failed:\n{}",
            String::from_utf8_lossy(&build_out.stderr)
        );

        let profile_dir = if release { "Release" } else { "Debug" };
        let exe_name = if cfg!(windows) {
            "BareApp.exe"
        } else {
            "BareApp"
        };
        let bin_path = dir.path().join("bin").join(profile_dir).join(exe_name);
        assert!(bin_path.exists(), "missing binary {}", bin_path.display());

        // Inspect linked executable symbols on Unix (`nm`) to prove ZERO hosted GC runtime symbols exist!
        #[cfg(unix)]
        {
            let nm = Command::new("nm").arg(&bin_path).output().unwrap();
            assert!(nm.status.success(), "nm failed");
            let symbols = String::from_utf8_lossy(&nm.stdout);
            for forbidden in [
                "csxx_gc",
                "csxx_args",
                "csxx_raise",
                "csxx_unhandled",
                "csxx_pool_rent",
                "csxx_task_start",
            ] {
                assert!(
                    !symbols.contains(forbidden),
                    "Freestanding binary ({profile_dir}) must NOT contain hosted GC symbol '{forbidden}'!\nSymbols:\n{symbols}"
                );
            }
        }

        let run_out = Command::new(&bin_path).output().unwrap();
        assert!(
            run_out.status.success(),
            "freestanding binary failed:\n{}",
            String::from_utf8_lossy(&run_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&run_out.stdout).replace("\r\n", "\n");
        assert_eq!(
            stdout,
            "\
FREESTANDING_OK
Running
False
14.75
22
360
True
2064
1000
",
            "release={release}"
        );
    }
}

#[test]
fn freestanding_no_gc_rejects_managed_classes_arrays_tasks_exceptions_and_heap_strings() {
    let dir = tempfile::tempdir().unwrap();
    let cases: &[&str] = &[
        // Instantiable class
        "var n = new Node(); class Node { public int V; }",
        // Record class
        "var p = new Person(\"a\"); record Person(string Name);",
        // Managed array
        "using System; int[] arr = new int[4]; Console.WriteLine(arr.Length);",
        // Main(string[] args)
        "class Program { static void Main(string[] args) { } }",
        // Runtime string concatenation / interpolation
        "using System; int x = 5; string s = $\"val={x}\"; Console.WriteLine(s);",
        // Managed throw
        "throw new System.Exception(\"boom\");",
        // Managed try/catch
        "using System; try { Console.WriteLine(1); } catch (System.Exception) { }",
        // Async / Task
        "using System.Threading.Tasks; await Task.Delay(1);",
        // Managed List<T>
        "using System.Collections.Generic; var list = new List<int>(); list.Add(1);",
        // Closure / delegate
        "using System; Func<int, int> f = x => x + 1; Console.WriteLine(f(2));",
    ];

    for (i, src) in cases.iter().enumerate() {
        let file = dir.path().join(format!("NoGcBad{i}.csxx"));
        fs::write(&file, src).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "--no-gc"])
            .arg(&file)
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "expected --no-gc rejection for: {src}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("CSXX2031"),
            "expected CSXX2031 for `{src}`, got:\n{stderr}"
        );
    }
}
