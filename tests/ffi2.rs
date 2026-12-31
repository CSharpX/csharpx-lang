//! End-to-end tests for Pillar 3 C FFI 2.0:
//! - IntPtr/nint, UIntPtr/nuint, void*, T*, ->, pointer indexing & arithmetic
//! - Structs by value (HFA float, 16-byte mixed, 32-byte sret/indirect) and by ref/out/pointer
//! - [UnmanagedCallersOnly] C-to-CSharpX callbacks with GC root bridging under CSXX_GC_STRESS=1
//! - Dynamic shared library loading ([DllImport("...")] + NativeLibrary + DllNotFoundException / EntryPointNotFoundException)
//! - Marshal unmanaged memory, UTF-8 string marshaling, SizeOf<T>, StructureToPtr<T>, PtrToStructure<T>

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn clang_bin() -> String {
    std::env::var("CSXX_CLANG").unwrap_or_else(|_| "clang".to_owned())
}

fn shared_lib_filename(stem: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{stem}.dylib")
    } else if cfg!(windows) {
        format!("{stem}.dll")
    } else {
        format!("lib{stem}.so")
    }
}

fn build_shared_c_library(dir: &Path, stem: &str, c_source: &str) -> PathBuf {
    let c_path = dir.join(format!("{stem}.c"));
    fs::write(&c_path, c_source).unwrap();
    let out_path = dir.join(shared_lib_filename(stem));
    let mut cmd = Command::new(clang_bin());
    if cfg!(target_os = "macos") {
        cmd.arg("-dynamiclib");
    } else {
        cmd.arg("-shared");
        if !cfg!(windows) {
            cmd.arg("-fPIC");
        }
    }
    let out = cmd
        .arg("-O2")
        .arg(&c_path)
        .arg("-o")
        .arg(&out_path)
        .output()
        .expect("failed to invoke clang to build test shared library");
    assert!(
        out.status.success(),
        "clang shared lib failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out_path
}

const FULL_TEST_C_LIB: &str = r#"
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdbool.h>

#ifdef _WIN32
#define EXPORT __declspec(dllexport)
#else
#define EXPORT __attribute__((visibility("default")))
#endif

typedef struct {
    int32_t value;
    int32_t edits;
} CounterBox;

typedef struct {
    float x;
    float y;
} Vec2f;

typedef struct {
    int64_t id;
    double score;
} Metric16;

typedef struct {
    double m00;
    double m01;
    double m10;
    double m11;
} Mat2x2;

EXPORT void *c_box_create(int32_t initial) {
    CounterBox *box = (CounterBox *)calloc(1, sizeof(CounterBox));
    box->value = initial;
    box->edits = 0;
    return box;
}

EXPORT int32_t c_box_add(void *handle, int32_t delta) {
    CounterBox *box = (CounterBox *)handle;
    box->value += delta;
    box->edits += 1;
    return box->value;
}

EXPORT int32_t c_box_edits(void *handle) {
    CounterBox *box = (CounterBox *)handle;
    return box->edits;
}

EXPORT void c_box_destroy(void *handle) {
    free(handle);
}

EXPORT Vec2f c_vec2f_add(Vec2f a, Vec2f b) {
    Vec2f r;
    r.x = a.x + b.x;
    r.y = a.y + b.y;
    return r;
}

EXPORT Metric16 c_metric_scale(Metric16 m, double factor, bool bump_id) {
    Metric16 out;
    out.id = bump_id ? (m.id + 100) : m.id;
    out.score = m.score * factor;
    return out;
}

EXPORT Mat2x2 c_mat_mul(Mat2x2 a, Mat2x2 b) {
    Mat2x2 r;
    r.m00 = a.m00 * b.m00 + a.m01 * b.m10;
    r.m01 = a.m00 * b.m01 + a.m01 * b.m11;
    r.m10 = a.m10 * b.m00 + a.m11 * b.m10;
    r.m11 = a.m10 * b.m01 + a.m11 * b.m11;
    return r;
}

EXPORT void c_swap_vec2f(Vec2f *inout, Vec2f *out_doubled) {
    float tmp = inout->x;
    inout->x = inout->y;
    inout->y = tmp;
    out_doubled->x = inout->x * 2.0f;
    out_doubled->y = inout->y * 2.0f;
}

EXPORT int32_t c_sum_int_buffer(const int32_t *buf, int32_t count) {
    int32_t total = 0;
    for (int32_t i = 0; i < count; ++i) {
        total += buf[i];
    }
    return total;
}

EXPORT const char *c_echo_greeting(const char *name_utf8, char *out_buf, int32_t cap) {
    const char *prefix = "Hello, ";
    size_t plen = strlen(prefix);
    size_t nlen = strlen(name_utf8);
    if ((int32_t)(plen + nlen + 2) > cap) return NULL;
    memcpy(out_buf, prefix, plen);
    memcpy(out_buf + plen, name_utf8, nlen);
    out_buf[plen + nlen] = '!';
    out_buf[plen + nlen + 1] = '\0';
    return out_buf;
}

typedef int32_t (* map_fn_t)(int32_t item, int32_t index);
typedef Vec2f (* vec_cb_t)(Vec2f v);

EXPORT int32_t c_apply_callback_sum(const int32_t *items, int32_t count, void *cb_raw) {
    map_fn_t cb = (map_fn_t)cb_raw;
    int32_t acc = 0;
    for (int32_t i = 0; i < count; ++i) {
        acc += cb(items[i], i);
    }
    return acc;
}

EXPORT Vec2f c_apply_vec_callback(Vec2f input, void *cb_raw) {
    vec_cb_t cb = (vec_cb_t)cb_raw;
    return cb(input);
}
"#;

#[test]
fn dynamic_dlopen_structs_pointers_marshal_and_callbacks_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let dylib = build_shared_c_library(dir.path(), "ffitest2", FULL_TEST_C_LIB);
    let dylib_str = dylib.to_str().unwrap().replace('\\', "\\\\");

    let csxx_src = format!(
        r#"using System;
using System.Runtime.InteropServices;

public struct Vec2f
{{
    public float X;
    public float Y;
    public Vec2f(float x, float y) {{ X = x; Y = y; }}
}}

public struct Metric16
{{
    public long Id;
    public double Score;
    public Metric16(long id, double score) {{ Id = id; Score = score; }}
}}

public struct Mat2x2
{{
    public double M00;
    public double M01;
    public double M10;
    public double M11;
    public Mat2x2(double a, double b, double c, double d) {{ M00 = a; M01 = b; M10 = c; M11 = d; }}
}}

public static class NativeLib
{{
    [DllImport("{dylib_str}", EntryPoint = "c_box_create")]
    public static extern nint CreateBox(int initial);

    [DllImport("{dylib_str}", EntryPoint = "c_box_add")]
    public static extern int AddBox(nint box, int delta);

    [DllImport("{dylib_str}", EntryPoint = "c_box_edits")]
    public static extern int BoxEdits(IntPtr box);

    [DllImport("{dylib_str}", EntryPoint = "c_box_destroy")]
    public static extern void DestroyBox(IntPtr box);

    [DllImport("{dylib_str}", EntryPoint = "c_vec2f_add")]
    public static extern Vec2f AddVec2f(Vec2f a, Vec2f b);

    [DllImport("{dylib_str}", EntryPoint = "c_metric_scale")]
    public static extern Metric16 ScaleMetric(Metric16 m, double factor, bool bumpId);

    [DllImport("{dylib_str}", EntryPoint = "c_mat_mul")]
    public static extern Mat2x2 MulMat(Mat2x2 a, Mat2x2 b);

    [DllImport("{dylib_str}", EntryPoint = "c_swap_vec2f")]
    public static extern void SwapVec2f(ref Vec2f inoutVec, out Vec2f doubled);

    [DllImport("{dylib_str}", EntryPoint = "c_sum_int_buffer")]
    public static unsafe extern int SumBuffer(int* buf, int count);

    [DllImport("{dylib_str}", EntryPoint = "c_echo_greeting")]
    public static extern IntPtr EchoGreeting(IntPtr nameUtf8, IntPtr outBuf, int cap);

    [DllImport("{dylib_str}", EntryPoint = "c_apply_callback_sum")]
    public static extern int ApplyCallbackSum(IntPtr items, int count, IntPtr callback);

    [DllImport("{dylib_str}", EntryPoint = "c_apply_vec_callback")]
    public static unsafe extern Vec2f ApplyVecCallback(Vec2f input, void* callback);

    [DllImport("nonexistent_csxx_library_xyz_9999")]
    public static extern int MissingDll();

    [DllImport("{dylib_str}", EntryPoint = "nonexistent_c_symbol_xyz_9999")]
    public static extern int MissingSym();

    [UnmanagedCallersOnly]
    public static int MapWithAllocation(int item, int index)
    {{
        // Allocate managed strings inside the C callback to exercise GC root bridging!
        string tag = "item-" + item.ToString() + "-" + index.ToString();
        return item * 10 + index + (tag.Length > 0 ? 1 : 0);
    }}

    [UnmanagedCallersOnly(EntryPoint = "app_exported_vec_cb")]
    public static Vec2f FlipAndScaleVec(Vec2f v)
    {{
        return new Vec2f(v.Y * 3.0f, v.X * 4.0f);
    }}
}}

class Program
{{
    static void Main()
    {{
        string liveAnchor = "GC-ROOT-SURVIVED";

        // 1. Opaque handle via nint / IntPtr
        nint box = NativeLib.CreateBox(10);
        int v1 = NativeLib.AddBox(box, 25);
        int v2 = NativeLib.AddBox(box, 7);
        int edits = NativeLib.BoxEdits(box);
        NativeLib.DestroyBox(box);
        Console.WriteLine($"box:{{v1}}:{{v2}}:{{edits}}:{{IntPtr.Size > 0}}");

        // 2. Structs by value (HFA 8B, Mixed 16B, Indirect/sret 32B) and ref/out
        Vec2f sum = NativeLib.AddVec2f(new Vec2f(1.5f, 2.25f), new Vec2f(3.5f, 4.75f));
        Metric16 met = NativeLib.ScaleMetric(new Metric16(42L, 12.5), 2.0, true);
        Mat2x2 prod = NativeLib.MulMat(new Mat2x2(1.0, 2.0, 3.0, 4.0), new Mat2x2(2.0, 0.0, 1.0, 2.0));
        Vec2f sw = new Vec2f(3.0f, 8.0f);
        NativeLib.SwapVec2f(ref sw, out Vec2f dbl);
        Console.WriteLine($"structs:{{sum.X}}:{{sum.Y}}:{{met.Id}}:{{met.Score}}:{{prod.M00}}:{{prod.M01}}:{{prod.M10}}:{{prod.M11}}:{{sw.X}}:{{sw.Y}}:{{dbl.X}}:{{dbl.Y}}");

        // 3. Marshal memory, UTF-8 strings, StructureToPtr/PtrToStructure, and unsafe T* / -> / indexing
        IntPtr utf8Name = Marshal.StringToCoTaskMemUTF8("CSharpX");
        IntPtr outBuf = Marshal.AllocHGlobal(64);
        IntPtr greetedPtr = NativeLib.EchoGreeting(utf8Name, outBuf, 64);
        string? greeted = Marshal.PtrToStringUTF8(greetedPtr);
        Marshal.FreeHGlobal(utf8Name);
        Marshal.FreeHGlobal(outBuf);

        int szMetric = Marshal.SizeOf<Metric16>();
        IntPtr structMem = Marshal.AllocHGlobal(szMetric);
        Marshal.StructureToPtr(new Metric16(777L, 99.5), structMem);
        Metric16 roundTrip = Marshal.PtrToStructure<Metric16>(structMem);
        Marshal.FreeHGlobal(structMem);

        int[] nums = new int[] {{ 4, 5, 6, 7 }};
        IntPtr rawNums = Marshal.AllocHGlobal(16);
        Marshal.Copy(nums, 0, rawNums, 4);
        int ptrSum = 0;
        unsafe
        {{
            int* p = (int*)rawNums;
            p[1] = 15;
            *(p + 2) = 26;
            ptrSum = NativeLib.SumBuffer(p, 4);

            Vec2f localVec = new Vec2f(9.0f, 11.0f);
            Vec2f* vp = &localVec;
            vp->X += 1.0f;
            ptrSum += (int)(vp->X + vp->Y);
        }}
        Marshal.FreeHGlobal(rawNums);
        Console.WriteLine($"marshal:{{greeted}}:{{szMetric}}:{{roundTrip.Id}}:{{roundTrip.Score}}:{{ptrSum}}");

        // Float offsets and lengths count elements. Preserve the exact bits of -0.0.
        float[] samples = new float[] {{ 7.0f, -0.0f, 1.25f, 8.0f }};
        float[] copied = new float[] {{ 9.0f, 0.0f, 0.0f, 10.0f }};
        nint rawFloats = Marshal.AllocHGlobal(8);
        Marshal.Copy(samples, 1, rawFloats, 2);
        int sign = Marshal.ReadInt32(rawFloats);
        Marshal.Copy(rawFloats, copied, 1, 2);
        Marshal.Copy(rawFloats, copied, copied.Length, 0);
        int rejected = 0;
        try {{ Marshal.Copy(samples, 3, rawFloats, 2); }}
        catch (ArgumentOutOfRangeException) {{ rejected++; }}
        try {{ Marshal.Copy(rawFloats, copied, -1, 1); }}
        catch (ArgumentOutOfRangeException) {{ rejected++; }}
        Marshal.FreeHGlobal(rawFloats);
        Console.WriteLine($"floats:{{sign}}:{{copied[0]}}:{{BitConverter.SingleToInt32Bits(copied[1])}}:{{copied[2]}}:{{copied[3]}}:{{rejected}}");

        // 4. [UnmanagedCallersOnly] callbacks (via Marshal.GetFunctionPointer & unsafe &Method)
        IntPtr cbItems = Marshal.AllocHGlobal(12);
        Marshal.Copy(new int[] {{ 2, 3, 4 }}, 0, cbItems, 3);
        IntPtr fnPtr = Marshal.GetFunctionPointer(NativeLib.MapWithAllocation);
        int cbTotal = NativeLib.ApplyCallbackSum(cbItems, 3, fnPtr);
        Marshal.FreeHGlobal(cbItems);

        Vec2f cbVec;
        unsafe
        {{
            void* vecCb = &NativeLib.FlipAndScaleVec;
            cbVec = NativeLib.ApplyVecCallback(new Vec2f(5.0f, 2.0f), vecCb);
        }}
        Console.WriteLine($"cb:{{cbTotal}}:{{cbVec.X}}:{{cbVec.Y}}:{{liveAnchor}}");

        // 5. NativeLibrary API + DllNotFoundException & EntryPointNotFoundException
        bool badTry = NativeLibrary.TryLoad("nonexistent_csxx_library_xyz_9999", out IntPtr zeroH);
        IntPtr libH = NativeLibrary.Load("{dylib_str}");
        bool hasSym = NativeLibrary.TryGetExport(libH, "c_vec2f_add", out IntPtr symAddr);
        bool missingSym = NativeLibrary.TryGetExport(libH, "no_such_sym", out IntPtr _);
        NativeLibrary.Free(libH);

        string caughtDll = "none";
        try {{ NativeLib.MissingDll(); }}
        catch (DllNotFoundException) {{ caughtDll = "DllNotFound"; }}

        string caughtSym = "none";
        try {{ NativeLib.MissingSym(); }}
        catch (EntryPointNotFoundException) {{ caughtSym = "EntryPointNotFound"; }}

        Console.WriteLine($"dl:{{badTry}}:{{zeroH == IntPtr.Zero}}:{{hasSym && symAddr != IntPtr.Zero}}:{{missingSym}}:{{caughtDll}}:{{caughtSym}}");
    }}
}}
"#
    );

    let app_file = dir.path().join("FfiApp.csxx");
    fs::write(&app_file, csxx_src).unwrap();

    for profile in [None, Some("--release")] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
        cmd.current_dir(dir.path())
            .env("CSXX_GC_STRESS", "1")
            .args(["run", "FfiApp.csxx"])
            .args(profile);
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "profile={profile:?} failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n");
        assert_eq!(
            stdout,
            "box:35:42:2:True\n\
             structs:5:7:142:25:4:4:10:8:8:3:16:6\n\
             marshal:Hello, CSharpX!:16:777:99.5:73\n\
             floats:-2147483648:9:-2147483648:1.25:10:2\n\
             cb:96:6:20:GC-ROOT-SURVIVED\n\
             dl:False:True:True:False:DllNotFound:EntryPointNotFound\n"
        );
    }
}

fn callback_program(source: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    let lib = build_shared_c_library(dir.path(), "callbacks", include_str!("ffi/delegate.c"));
    let code = source.replace(
        "CALLBACK_LIBRARY",
        &lib.to_str().unwrap().replace('\\', "\\\\"),
    );
    fs::write(dir.path().join("Program.csxx"), code).unwrap();
    for profile in [None, Some("--release")] {
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["run", "Program.csxx"])
            .args(profile)
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_WORKERS", "2")
            .output()
            .unwrap();
        assert!(result.status.success(), "{profile:?} {result:?}");
        assert_eq!(
            String::from_utf8_lossy(&result.stdout).replace("\r\n", "\n"),
            expected
        );
    }
}

#[test]
fn delegate_pointers_use_native_scalar_abi_and_reentrant_gc_frames() {
    callback_program(
        include_str!("ffi/Delegate.csxx"),
        "54\n48\n51\n403\nTrue\n51\n123\n2\n21\n20\n",
    );
}

#[cfg(unix)]
#[test]
fn delegate_handles_expire_before_gc_reuse_and_follow_suspended_tasks() {
    callback_program(include_str!("ffi/Weak.csxx"), "Delegate lifetime passed\n");
}

#[test]
fn reject_nonblittable_delegates_and_ordinary_interfaces() {
    let dir = tempfile::tempdir().unwrap();
    for input in [
        "D d = x=>x; var p=Marshal.GetFunctionPointerForDelegate(d); delegate string D(string x);",
        "D d = null; var p=Marshal.GetFunctionPointerForDelegate(d); interface D { void Invoke(int i); }",
        "D d = null; var p=Marshal.GetFunctionPointerForDelegate(d); delegate bool D(bool b);",
        "D d = x=>x; var p=Marshal.GetFunctionPointerForDelegate<F>(d); delegate int D(int i); delegate int F(int i);",
    ] {
        fs::write(
            dir.path().join("Bad.csxx"),
            format!("using System; using System.Runtime.InteropServices; {input}"),
        )
        .unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(dir.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert!(!result.status.success(), "{input}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("CSXX2011"),
            "{input}: {result:?}"
        );
    }
}
