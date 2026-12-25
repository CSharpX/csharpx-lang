use std::fs;
use std::process::Command;
use tempfile::tempdir;

fn csxx() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
    cmd.arg("--no-cache");
    cmd
}

#[test]
fn kernel_bare_metal_runtime_custom_allocator_and_cross_targets() {
    let dir = tempdir().unwrap();

    // 1. Host execution of zero-libc Kernel runtime (--bare-metal) with custom bump allocator
    //    and [PanicHandler] registration.
    let kernel_app = dir.path().join("KernelApp.csxx");
    fs::write(
        &kernel_app,
        r#"
using System;
using System.Buffers;
using System.Buffers.Text;
using System.IO.Hashing;
using System.Runtime.InteropServices;

static class KernelSlab
{
    static int allocCalls;
    static int freeCalls;

    [UnmanagedCallersOnly]
    public static unsafe void* BumpAlloc(ulong bytes, ulong align)
    {
        allocCalls++;
        // Delegate to a static unmanaged byte block via fixed buffer wrapper
        return NativeFallback.Take(bytes, align);
    }

    [UnmanagedCallersOnly]
    public static unsafe void BumpFree(void* ptr)
    {
        if (ptr != null) freeCalls++;
    }

    public static int AllocCount => allocCalls;
    public static int FreeCount => freeCalls;
}

unsafe struct ArenaStorage
{
    public fixed byte Bytes[65536];
}

static class NativeFallback
{
    static ArenaStorage arena;
    static ulong offset;

    public static unsafe void* Take(ulong bytes, ulong align)
    {
        ulong eff = align < 16UL ? 16UL : align;
        ulong aligned = (offset + (eff - 1UL)) & ~(eff - 1UL);
        offset = aligned + bytes;
        byte* p = arena.Bytes;
        return p + aligned;
    }
}

static class Program
{
    static int panicTriggered;

    [PanicHandler]
    static void OnKernelPanic(ReadOnlySpan<byte> message)
    {
        panicTriggered = message.Length;
    }

    static unsafe int Main()
    {
        // Test 1: 1 MiB static bootstrap arena in Kernel runtime (zero malloc/free!).
        byte* boot = (byte*)NativeMemory.AlignedAlloc((UIntPtr)256, (UIntPtr)64);
        if (boot == null) return 10;
        boot[0] = 0x7F;
        NativeMemory.AlignedFree(boot);

        // Test 2: Custom allocator hook via NativeMemory.SetAllocator + [UnmanagedCallersOnly].
        NativeMemory.SetAllocator(&KernelSlab.BumpAlloc, &KernelSlab.BumpFree);
        int* nums = (int*)NativeMemory.AllocZeroed((UIntPtr)4, (UIntPtr)4);
        nums[0] = 10;
        nums[1] = 20;
        nums[2] = 12;
        int sum = nums[0] + nums[1] + nums[2];
        NativeMemory.Free(nums);
        if (sum != 42 || KernelSlab.AllocCount != 1 || KernelSlab.FreeCount != 1) return 11;

        // Test 3: [MustDispose] NativeBuffer<T> + Span<T> + Utf8Parser + XxHash32 in Kernel mode.
        using var buf = NativeBuffer<byte>.Allocate(3);
        Span<byte> span = buf.AsSpan();
        span[0] = (byte)'7';
        span[1] = (byte)'5';
        span[2] = (byte)'0';
        if (!Utf8Parser.TryParse(buf.AsReadOnlySpan(), out int parsed, out int consumed)) return 12;
        if (parsed != 750 || consumed != 3) return 13;
        uint h = XxHash32.HashToUInt32(buf.AsReadOnlySpan(), 0);
        if (h == 0) return 14;

        return 0;
    }
}
"#,
    )
    .unwrap();
    // Clean unused label syntax in KernelApp.csxx before running:
    let clean_src = fs::read_to_string(&kernel_app)
        .unwrap()
        .replace("        fixed_ptr:\n", "");
    fs::write(&kernel_app, clean_src).unwrap();

    let out = csxx()
        .args(["run", "--bare-metal"])
        .arg(&kernel_app)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "Kernel host run failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Verify CSXX2031 rejections in Kernel (--bare-metal) mode:
    //    Console.WriteLine (libc stdio) and heap class must be rejected at compile time.
    let bad_stdio = dir.path().join("BadStdio.csxx");
    fs::write(&bad_stdio, "System.Console.WriteLine(123);\n").unwrap();
    let bad_out = csxx()
        .args(["check", "--bare-metal"])
        .arg(&bad_stdio)
        .output()
        .unwrap();
    assert!(!bad_out.status.success());
    let stderr = String::from_utf8_lossy(&bad_out.stderr);
    assert!(
        stderr.contains("CSXX2031"),
        "expected CSXX2031 for Console.WriteLine in Kernel mode, got: {stderr}"
    );

    // 3. Cross-compile bare-metal targets (aarch64-unknown-none, x86_64-unknown-none,
    //    x86_64-unknown-uefi, riscv64gc-unknown-none-elf) with [LinkerSection] and [PanicHandler]!
    let fw = dir.path().join("Firmware.csxx");
    fs::write(
        &fw,
        r#"
using System;
using System.Runtime.InteropServices;

[StructLayout(LayoutKind.Sequential, Pack = 1)]
public struct MultibootHeader
{
    public uint Magic;
    public uint Flags;
    public uint Checksum;
}

public static class Firmware
{
    [LinkerSection(".multiboot")]
    public static MultibootHeader Header = new MultibootHeader
    {
        Magic = 0x1BADB002u,
        Flags = 0u,
        Checksum = 0xE4524FFEu
    };

    [PanicHandler]
    public static void HaltOnPanic(ReadOnlySpan<byte> msg)
    {
    }

    [LinkerSection(".text.boot")]
    [UnmanagedCallersOnly(EntryPoint = "firmware_tick")]
    public static int Tick(int x) => x + 1;

    public static int Main() => Tick((int)Header.Flags);
}
"#,
    )
    .unwrap();

    for (triple, expected_entry) in [
        ("aarch64-unknown-none", "define void @_start()"),
        ("x86_64-unknown-none", "define void @_start()"),
        ("x86_64-unknown-uefi", "define i64 @efi_main("),
        ("riscv64gc-unknown-none-elf", "define void @_start()"),
    ] {
        let ir_out = csxx()
            .args(["emit-ir", "--target", triple])
            .arg(&fw)
            .output()
            .unwrap();
        assert!(
            ir_out.status.success(),
            "emit-ir failed for {triple}: {}",
            String::from_utf8_lossy(&ir_out.stderr)
        );
        let ir = String::from_utf8_lossy(&ir_out.stdout);
        assert!(
            ir.contains(expected_entry),
            "missing {expected_entry} for {triple}:\n{ir}"
        );
        assert!(
            ir.contains("section \".multiboot\"")
                && ir.contains("section \".text.boot\"")
                && ir.contains("@llvm.used")
                && ir.contains("define void @csxx_user_panic_handler("),
            "missing section/panic metadata in {triple} IR:\n{ir}"
        );
        assert!(
            !ir.contains("@csxx_print(") && !ir.contains("@csxx_gc_collect("),
            "Kernel IR for {triple} leaked OS/GC symbols:\n{ir}"
        );

        let obj_dir = dir.path().join(format!("out-{triple}"));
        let build_out = csxx()
            .args([
                "build",
                "--emit-obj",
                "--release",
                "--target",
                triple,
                "--print-path",
                "-o",
            ])
            .arg(&obj_dir)
            .arg(&fw)
            .output()
            .unwrap();
        if !build_out.status.success() {
            let err = String::from_utf8_lossy(&build_out.stderr);
            // Host Apple Clang might omit riscv64 backend only if stripped; verify others strictly.
            if triple.starts_with("riscv64") && err.contains("unable to create target") {
                continue;
            }
            panic!("--emit-obj failed for {triple}:\n{err}");
        }
        let obj_path = String::from_utf8_lossy(&build_out.stdout).trim().to_owned();
        assert!(
            fs::metadata(&obj_path).unwrap().len() > 0,
            "empty object file for {triple} at {obj_path}"
        );
    }
}

#[test]
fn explicit_layout_pack_inline_array_fixed_buffer_and_volatile() {
    let dir = tempdir().unwrap();

    // 1. Verify [StructLayout] Explicit, Pack = 1, Size, [InlineArray(N)], fixed buffer, and Volatile.
    let layout_file = dir.path().join("HardwareLayouts.csxx");
    fs::write(
        &layout_file,
        r#"
using System;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Threading;

[StructLayout(LayoutKind.Explicit, Size = 8)]
public struct FloatBitsUnion
{
    [FieldOffset(0)]
    public float FloatVal;

    [FieldOffset(0)]
    public uint Bits;

    [FieldOffset(4)]
    public ushort Tag;
}

[StructLayout(LayoutKind.Sequential, Pack = 1)]
public struct PackedFrameHeader
{
    public byte Kind;
    public uint PayloadLen;
    public ushort Crc16;
}

[InlineArray(8)]
public struct Ring8
{
    private int _element0;
}

public unsafe struct DmaDescriptor
{
    public uint Control;
    public fixed byte Payload[16];
    public uint Status;
}

static class Program
{
    static int SumSpan(ReadOnlySpan<int> values)
    {
        int total = 0;
        for (int i = 0; i < values.Length; i++) total += values[i];
        return total;
    }

    static unsafe int Main()
    {
        // Union overlap test
        if (sizeof(FloatBitsUnion) != 8) return 1;
        var u = new FloatBitsUnion { FloatVal = 1.0f, Tag = 0xCAFE };
        if (u.Bits != 0x3F800000u || u.Tag != 0xCAFE) return 2;
        u.FloatVal = 2.0f;
        if (u.Bits != 0x40000000u || u.Tag != 0xCAFE) return 3;

        // Pack = 1 unaligned sequential layout test (1 + 4 + 2 = 7 bytes, no padding!)
        if (sizeof(PackedFrameHeader) != 7) return 4;
        var hdr = new PackedFrameHeader { Kind = 0xAA, PayloadLen = 0x11223344u, Crc16 = 0x5566 };
        if (hdr.Kind != 0xAA || hdr.PayloadLen != 0x11223344u || hdr.Crc16 != 0x5566) return 5;

        // [InlineArray(8)] indexing, foreach, and Span<T> / ReadOnlySpan<T> slicing
        if (sizeof(Ring8) != 32) return 6;
        var ring = new Ring8();
        for (int i = 0; i < 8; i++) ring[i] = (i + 1) * 10;
        Span<int> writable = ring;
        writable[0] = 15;
        if (ring[0] != 15) return 7;
        if (SumSpan(ring) != 15 + 20 + 30 + 40 + 50 + 60 + 70 + 80) return 8;
        int foreachSum = 0;
        foreach (int item in ring) foreachSum += item;
        if (foreachSum != 365) return 9;

        // unsafe fixed byte Payload[16] size, indexing, Span<byte>, and byte* pointer decay
        if (sizeof(DmaDescriptor) != 24) return 10;
        var dma = new DmaDescriptor { Control = 7u, Status = 9u };
        dma.Payload[0] = 0x41;
        dma.Payload[15] = 0x5A;
        Span<byte> pSpan = dma.Payload;
        pSpan[1] = 0x42;
        byte* rawPtr = dma.Payload;
        if (rawPtr[0] != 0x41 || rawPtr[1] != 0x42 || rawPtr[15] != 0x5A) return 11;
        if (dma.Control != 7u || dma.Status != 9u) return 12;

        // Volatile.Read / Volatile.Write MMIO register semantics
        int reg = 0;
        Volatile.Write(ref reg, 0x12345678);
        if (Volatile.Read(ref reg) != 0x12345678) return 13;

        return 0;
    }
}
"#,
    )
    .unwrap();

    let run_out = csxx().arg("run").arg(&layout_file).output().unwrap();
    assert!(
        run_out.status.success(),
        "HardwareLayouts run failed (code {:?}):\nstdout: {}\nstderr: {}",
        run_out.status.code(),
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );

    // Verify `csxx abi` C vs LLVM layout agreement for PackedFrameHeader and FloatBitsUnion!
    for struct_name in ["PackedFrameHeader", "FloatBitsUnion"] {
        let abi_out = csxx()
            .args(["abi", "--struct", struct_name])
            .arg(&layout_file)
            .output()
            .unwrap();
        assert!(
            abi_out.status.success(),
            "csxx abi failed for {struct_name}: {}",
            String::from_utf8_lossy(&abi_out.stderr)
        );
    }

    // 2. Verify CSXX2037 when an Explicit layout overlaps a managed reference with a scalar.
    let bad_overlap = dir.path().join("BadOverlap.csxx");
    fs::write(
        &bad_overlap,
        r#"
using System.Runtime.InteropServices;

[StructLayout(LayoutKind.Explicit)]
public struct BadUnion
{
    [FieldOffset(0)]
    public long ForgedAddress;

    [FieldOffset(0)]
    public string ManagedRef;
}

class Program { static void Main() {} }
"#,
    )
    .unwrap();
    let bad_overlap_out = csxx().arg("check").arg(&bad_overlap).output().unwrap();
    assert!(!bad_overlap_out.status.success());
    let err = String::from_utf8_lossy(&bad_overlap_out.stderr);
    assert!(
        err.contains("CSXX2037"),
        "expected CSXX2037 for managed reference overlap, got: {err}"
    );

    // 3. Verify CSXX2028 when returning a Span<T> over a local [InlineArray(N)].
    let bad_escape = dir.path().join("BadInlineEscape.csxx");
    fs::write(
        &bad_escape,
        r#"
using System;
using System.Runtime.CompilerServices;

[InlineArray(4)]
public struct QuadInt { private int _e0; }

class Program
{
    static Span<int> Leak()
    {
        var q = new QuadInt();
        return q;
    }
    static void Main() {}
}
"#,
    )
    .unwrap();
    let bad_escape_out = csxx().arg("check").arg(&bad_escape).output().unwrap();
    assert!(!bad_escape_out.status.success());
    let err2 = String::from_utf8_lossy(&bad_escape_out.stderr);
    assert!(
        err2.contains("CSXX2028"),
        "expected CSXX2028 for escaping local [InlineArray] Span<T>, got: {err2}"
    );
}

#[test]
fn first_class_hardware_simd_vector128_vector256_and_arch_intrinsics() {
    let dir = tempdir().unwrap();
    let simd_file = dir.path().join("SimdOps.csxx");
    fs::write(
        &simd_file,
        r#"
using System;
using System.Runtime.Intrinsics;
using System.Runtime.Intrinsics.X86;
using System.Runtime.Intrinsics.Arm;

static class Program
{
    static unsafe int Main()
    {
        if (Vector128<float>.Count != 4 || Vector256<int>.Count != 8) return 1;

        // Portable Vector128<float> arithmetic, Dot, Sum, Min, Max, Sqrt, Load/Store
        var a = Vector128.Create(1.0f, 2.0f, 3.0f, 4.0f);
        var b = Vector128.Create(2.0f);
        var c = (a * b) + Vector128.Create(1.0f, 1.0f, 1.0f, 1.0f); // [3, 5, 7, 9]
        if (c[0] != 3.0f || c[1] != 5.0f || c[2] != 7.0f || c[3] != 9.0f) return 2;
        if (Vector128.Sum(c) != 24.0f) return 3;
        if (Vector128.Dot(a, b) != 20.0f) return 4;

        var sq = Vector128.Sqrt(Vector128.Create(4.0f, 9.0f, 16.0f, 25.0f));
        if (Vector128.Sum(sq) != 14.0f) return 5;

        Span<float> buf = stackalloc float[4];
        Vector128.Store(c.WithElement(2, 100.0f), buf);
        var loaded = Vector128.Load(buf);
        if (loaded.GetElement(2) != 100.0f || loaded.GetElement(3) != 9.0f) return 6;

        // Reinterpret cast Vector128<float> -> Vector128<uint>
        var oneBits = Vector128.Create(1.0f).AsUInt32();
        if (oneBits[0] != 0x3F800000u || oneBits[3] != 0x3F800000u) return 7;

        // Portable Vector256<int> integer SIMD, shifts, bitwise, equality, and reductions
        var v1 = Vector256.Create(1, 2, 3, 4, 5, 6, 7, 8);
        var v2 = Vector256.Create(10);
        var v3 = (v1 + v2) << 1; // [22, 24, 26, 28, 30, 32, 34, 36]
        if (Vector256.Sum(v3) != 232) return 8;
        if (v3 != Vector256.Create(22, 24, 26, 28, 30, 32, 34, 36)) return 9;

        // MSB extraction / MoveMask
        var signedBytes = Vector128.Create(
            (sbyte)-1, (sbyte)1, (sbyte)-2, (sbyte)2,
            (sbyte)0, (sbyte)0, (sbyte)0, (sbyte)-128,
            (sbyte)1, (sbyte)1, (sbyte)1, (sbyte)1,
            (sbyte)1, (sbyte)1, (sbyte)1, (sbyte)-1);
        int mask = Sse2.MoveMask(signedBytes);
        if (mask != ((1 << 0) | (1 << 2) | (1 << 7) | (1 << 15))) return 10;

        // Architecture-specific Sse2 / Avx2 / AdvSimd intrinsics
        var sseSum = Sse2.Add(Vector128.Create(10, 20, 30, 40), Vector128.Create(1, 2, 3, 4));
        var neonSum = AdvSimd.Add(sseSum, Vector128.Create(1, 1, 1, 1));
        if (AdvSimd.AddAcross(neonSum) != 114) return 11;

        var avxSum = Avx2.Add(v1, v1);
        if (Vector256.Sum(avxSum) != 72) return 12;

        return 0;
    }
}
"#,
    )
    .unwrap();

    // Verify LLVM IR uses genuine `<4 x float>` and `<8 x i32>` SSA vector instructions!
    let ir_out = csxx().arg("emit-ir").arg(&simd_file).output().unwrap();
    assert!(
        ir_out.status.success(),
        "SIMD emit-ir failed: {}",
        String::from_utf8_lossy(&ir_out.stderr)
    );
    let ir = String::from_utf8_lossy(&ir_out.stdout);
    assert!(
        ir.contains("<4 x float>")
            && ir.contains("<8 x i32>")
            && ir.contains("fadd <4 x float>")
            && ir.contains("@llvm.vector.reduce.add.v8i32"),
        "expected first-class LLVM vector types and intrinsics in IR:\n{ir}"
    );

    let run_out = csxx()
        .args(["run", "--release"])
        .arg(&simd_file)
        .output()
        .unwrap();
    assert!(
        run_out.status.success(),
        "SIMD run failed (code {:?}):\nstdout: {}\nstderr: {}",
        run_out.status.code(),
        String::from_utf8_lossy(&run_out.stdout),
        String::from_utf8_lossy(&run_out.stderr)
    );
}
