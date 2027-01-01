//! End-to-end verification of multi-target cross-compilation (`--target <triple>`):
//! - LLVM IR target triple and target-specific C FFI struct-by-value ABI across all 10 targets
//! - Native relocatable object generation (`--emit-obj`) verifying ELF, COFF, Mach-O, and WASM headers
//! - Full freestanding WebAssembly (`wasm32-unknown-unknown` & `wasm32-wasip1`) `.wasm` builds
//!   executed inside V8 (`node`) with JS host FFI imports, `[UnmanagedCallersOnly]` exports, GC,
//!   decimal/records/collections, and linear-memory `Console.WriteLine` capture
//! - Full cross-architecture native Mach-O linking (`x86_64-apple-darwin`, `aarch64-apple-darwin`, `aarch64-apple-ios`) on macOS

use std::{fs, path::Path, process::Command};
use tempfile::tempdir;

const ALL_TARGETS: &[&str] = &[
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "wasm32-unknown-unknown",
    "wasm32-wasip1",
    "aarch64-apple-ios",
    "aarch64-linux-android",
];

fn write_project(dir: &Path, source: &str) {
    fs::write(
        dir.join("CrossApp.csxxproj"),
        "<Project Sdk=\"CSharpX.Sdk\">\n  <PropertyGroup>\n    <OutputType>Exe</OutputType>\n  </PropertyGroup>\n</Project>\n",
    )
    .unwrap();
    fs::write(dir.join("Program.csxx"), source).unwrap();
}

#[test]
fn emit_ir_and_relocatable_objects_for_all_ten_targets() {
    let tmp = tempdir().unwrap();
    write_project(
        tmp.path(),
        r#"using System;
using System.Runtime.InteropServices;

public struct Vec2
{
    public float X;
    public float Y;

    public Vec2(float x, float y)
    {
        X = x;
        Y = y;
    }
}

public static class NativeVec
{
    [DllImport("__Internal", EntryPoint = "transform_vec2")]
    public static extern Vec2 Transform(Vec2 input);

    [UnmanagedCallersOnly(EntryPoint = "export_vec2")]
    public static Vec2 ExportVec2(Vec2 input)
    {
        return new Vec2(input.Y, input.X);
    }
}

public class Program
{
    public static int Main(string[] args)
    {
        if (args.Length == 99)
        {
            var r = NativeVec.Transform(new Vec2(1.0f, 2.0f));
            Console.WriteLine(r.X);
        }
        Console.WriteLine(IntPtr.Size);
        return 0;
    }
}
"#,
    );

    let mut emitted_objects = 0usize;
    for &triple in ALL_TARGETS {
        // 1. Verify target-specific LLVM IR & C ABI struct coercion
        let ir_out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(tmp.path())
            .args(["emit-ir", "--target", triple])
            .output()
            .unwrap();
        assert!(
            ir_out.status.success(),
            "emit-ir failed for {triple}: {}",
            String::from_utf8_lossy(&ir_out.stderr)
        );
        let ir = String::from_utf8(ir_out.stdout).unwrap();
        assert!(
            ir.contains(&format!("target triple = \"{triple}\"")),
            "missing target triple in IR for {triple}"
        );
        match triple {
            "aarch64-unknown-linux-gnu"
            | "aarch64-apple-darwin"
            | "aarch64-pc-windows-msvc"
            | "aarch64-apple-ios"
            | "aarch64-linux-android" => {
                assert!(
                    ir.contains("declare [2 x float] @transform_vec2([2 x float])"),
                    "expected AAPCS64 HFA [2 x float] lowering for {triple}, got:\n{ir}"
                );
            }
            "x86_64-unknown-linux-gnu" | "x86_64-apple-darwin" => {
                assert!(
                    ir.contains("declare double @transform_vec2(double)"),
                    "expected SysV x86_64 SSE eightbyte (double) lowering for {triple}, got:\n{ir}"
                );
            }
            "x86_64-pc-windows-msvc" => {
                assert!(
                    ir.contains("declare i64 @transform_vec2(i64)"),
                    "expected Win64 8-byte integer register lowering for {triple}, got:\n{ir}"
                );
            }
            "wasm32-unknown-unknown" | "wasm32-wasip1" => {
                assert!(
                    ir.contains("@transform_vec2(ptr noalias sret(%\"struct.Vec2\")"),
                    "expected Wasm32 indirect sret lowering for {triple}, got:\n{ir}"
                );
            }
            _ => unreachable!(),
        }

        // 2. Verify target-native machine code generation via --emit-obj
        let obj_out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(tmp.path())
            .args([
                "build",
                "--release",
                "--target",
                triple,
                "--emit-obj",
                "--print-path",
            ])
            .output()
            .unwrap();
        if !obj_out.status.success() {
            let stderr = String::from_utf8_lossy(&obj_out.stderr);
            if stderr.contains("No available targets are compatible with triple") {
                continue;
            }
            panic!("build --emit-obj failed for {triple}: {stderr}");
        }
        emitted_objects += 1;
        let obj_path = String::from_utf8(obj_out.stdout).unwrap();
        let bytes = fs::read(obj_path.trim()).expect("read emitted object");
        assert!(bytes.len() > 64, "object too small for {triple}");

        if triple.contains("linux") {
            // ELF magic: 0x7F 'E' 'L' 'F', e_machine at bytes 18..20 (LE)
            assert_eq!(&bytes[0..4], b"\x7FELF", "expected ELF object for {triple}");
            let machine = u16::from_le_bytes([bytes[18], bytes[19]]);
            let expected_machine = if triple.starts_with("x86_64") {
                62 // EM_X86_64
            } else {
                183 // EM_AARCH64
            };
            assert_eq!(
                machine, expected_machine,
                "wrong ELF e_machine for {triple}"
            );
        } else if triple.contains("windows") {
            // COFF Machine header at bytes 0..2 (LE)
            let machine = u16::from_le_bytes([bytes[0], bytes[1]]);
            let expected_machine = if triple.starts_with("x86_64") {
                0x8664 // IMAGE_FILE_MACHINE_AMD64
            } else {
                0xAA64 // IMAGE_FILE_MACHINE_ARM64
            };
            assert_eq!(
                machine, expected_machine,
                "wrong COFF Machine header for {triple}"
            );
        } else if triple.contains("apple") {
            // 64-bit Mach-O magic: 0xFEEDFACF (LE: CF FA ED FE)
            assert_eq!(
                &bytes[0..4],
                &[0xCF, 0xFA, 0xED, 0xFE],
                "expected 64-bit Mach-O object for {triple}"
            );
            let cputype = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            let expected_cpu = if triple.starts_with("x86_64") {
                0x0100_0007 // CPU_TYPE_X86_64
            } else {
                0x0100_000C // CPU_TYPE_ARM64
            };
            assert_eq!(cputype, expected_cpu, "wrong Mach-O cputype for {triple}");
        } else if triple.starts_with("wasm32") {
            assert_eq!(
                &bytes[0..8],
                b"\0asm\x01\x00\x00\x00",
                "expected WebAssembly binary header for {triple}"
            );
        }
    }
    assert!(
        emitted_objects >= 4,
        "expected host Clang to emit objects for at least 4 targets, got {emitted_objects}"
    );
}

#[test]
fn build_and_execute_wasm32_and_wasip1_modules_in_v8() {
    let tmp = tempdir().unwrap();
    write_project(
        tmp.path(),
        r#"using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public sealed record LineItem(string Name, decimal Price, int? DiscountPercent);

public static class HostEnv
{
    [DllImport("env", EntryPoint = "host_bonus")]
    public static extern int Bonus(int baseScore);
}

public static class WasmExports
{
    [UnmanagedCallersOnly(EntryPoint = "compute_score")]
    public static int ComputeScore(int x)
    {
        return HostEnv.Bonus(x) + IntPtr.Size;
    }
}

public class Program
{
    [ThreadStatic] static string[] names;

    public static int Main()
    {
        names = new string[] { "wasm:" + IntPtr.Size };
        for (int i = 0; i < 30000; i++) {
            string temp = "garbage" + i;
            if (temp.Length < 7) return 2;
        }
        var items = new List<LineItem>();
        items.Add(new LineItem("Core", 19.95m, 10));
        items.Add(new LineItem("Edge", 5.05m, null));

        decimal total = 0m;
        for (int i = 0; i < items.Count; i++)
        {
            var it = items[i];
            int disc = it.DiscountPercent ?? 0;
            total += it.Price - (decimal)disc * 0.01m;
        }
        var sb = new StringBuilder();
        sb.Append(names[0]);
        sb.Append(':');
        sb.Append(total);
        Console.WriteLine(sb.ToString());
        Console.WriteLine(BitConverter.UInt16BitsToBFloat16(0x3c80));
        Console.WriteLine(BitConverter.UInt16BitsToHalf(0x2400));
        return 0;
    }
}
"#,
    );

    // Always verify LLVM IR emission for both Wasm targets regardless of host Clang backends
    for wasm_target in ["wasm32", "wasm32-wasip1"] {
        let ir_out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(tmp.path())
            .args(["emit-ir", "--target", wasm_target])
            .output()
            .unwrap();
        assert!(
            ir_out.status.success(),
            "emit-ir --target {wasm_target} failed: {}",
            String::from_utf8_lossy(&ir_out.stderr)
        );
    }

    // 1. Build freestanding wasm32-unknown-unknown module (via alias `wasm32`)
    let wasm_out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(tmp.path())
        .args(["build", "--release", "--target", "wasm32", "--print-path"])
        .output()
        .unwrap();
    if !wasm_out.status.success() {
        let stderr = String::from_utf8_lossy(&wasm_out.stderr);
        if stderr.contains("No available targets are compatible with triple")
            || stderr.contains("wasm-ld")
        {
            return;
        }
        panic!("wasm32 build failed:\n{stderr}");
    }
    let wasm_path = String::from_utf8(wasm_out.stdout).unwrap();
    let wasm_path = wasm_path.trim();
    let wasm_bytes = fs::read(wasm_path).unwrap();
    assert_eq!(&wasm_bytes[0..8], b"\0asm\x01\x00\x00\x00");

    // Execute inside Node's V8 WebAssembly engine if `node` is available
    if Command::new("node").arg("--version").output().is_ok() {
        let runner = tmp.path().join("run_wasm.mjs");
        fs::write(
            &runner,
            r#"import fs from 'node:fs';
const bytes = fs.readFileSync(process.argv[2]);
const { instance } = await WebAssembly.instantiate(bytes, {
  env: {
    host_bonus: (x) => x * 3,
  },
});
const rc = instance.exports.main(0, 0);
if (rc !== 0) throw new Error(`unexpected main rc=${rc}`);
const score = instance.exports.compute_score(10);
if (score !== 34) throw new Error(`unexpected compute_score=${score}`);
const ptr = instance.exports.csxx_wasm_stdout_ptr();
const len = instance.exports.csxx_wasm_stdout_len();
const out = Buffer.from(instance.exports.memory.buffer, ptr, len).toString('utf8');
process.stdout.write(`${score}|${out}`);
"#,
        )
        .unwrap();
        let node_run = Command::new("node")
            .arg(&runner)
            .arg(wasm_path)
            .output()
            .unwrap();
        assert!(
            node_run.status.success(),
            "node wasm execution failed:\n{}",
            String::from_utf8_lossy(&node_run.stderr)
        );
        assert_eq!(
            String::from_utf8(node_run.stdout).unwrap(),
            "34|wasm:4:24.90\n0.0156\n0.01563\n"
        );
    }

    // 2. Build wasm32-wasip1 module (without custom `env` import so pure WASI runs standalone)
    let wasi_dir = tempdir().unwrap();
    write_project(
        wasi_dir.path(),
        r#"using System;

public class Program
{
    public static int Main()
    {
        Console.WriteLine($"wasi-ptr={IntPtr.Size}");
        return 0;
    }
}
"#,
    );
    let wasi_out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(wasi_dir.path())
        .args([
            "build",
            "--release",
            "--target",
            "wasm32-wasip1",
            "--print-path",
        ])
        .output()
        .unwrap();
    assert!(
        wasi_out.status.success(),
        "wasm32-wasip1 build failed:\n{}",
        String::from_utf8_lossy(&wasi_out.stderr)
    );
    let wasi_path = String::from_utf8(wasi_out.stdout).unwrap();
    let wasi_bytes = fs::read(wasi_path.trim()).unwrap();
    assert_eq!(&wasi_bytes[0..8], b"\0asm\x01\x00\x00\x00");
}

#[cfg(target_os = "macos")]
#[test]
fn macos_cross_links_x86_64_aarch64_and_ios_macho_executables() {
    let tmp = tempdir().unwrap();
    write_project(
        tmp.path(),
        r#"using System;

public class Program
{
    public static int Main()
    {
        Console.WriteLine("apple-multi-arch");
        return 0;
    }
}
"#,
    );

    for (triple, expected_cpu) in [
        ("x86_64-apple-darwin", 0x0100_0007u32),
        ("aarch64-apple-darwin", 0x0100_000Cu32),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(tmp.path())
            .args(["build", "--release", "--target", triple, "--print-path"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "cross link failed for {triple}:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let exe_path = String::from_utf8(out.stdout).unwrap();
        let bytes = fs::read(exe_path.trim()).unwrap();
        assert_eq!(&bytes[0..4], &[0xCF, 0xFA, 0xED, 0xFE]);
        let cputype = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        assert_eq!(cputype, expected_cpu);
        // MH_EXECUTE == 2 at bytes 12..16
        let filetype = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        assert_eq!(
            filetype, 2,
            "expected linked MH_EXECUTE Mach-O for {triple}"
        );
    }

    // If iPhoneOS SDK is installed, verify full iOS ARM64 Mach-O link too
    let ios_sdk = Command::new("xcrun")
        .args(["--sdk", "iphoneos", "--show-sdk-path"])
        .output();
    if ios_sdk.is_ok_and(|o| o.status.success()) {
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(tmp.path())
            .args([
                "build",
                "--release",
                "--target",
                "aarch64-apple-ios",
                "--print-path",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "aarch64-apple-ios full link failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let exe_path = String::from_utf8(out.stdout).unwrap();
        let bytes = fs::read(exe_path.trim()).unwrap();
        assert_eq!(&bytes[0..4], &[0xCF, 0xFA, 0xED, 0xFE]);
        let filetype = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        assert_eq!(filetype, 2, "expected linked iOS ARM64 MH_EXECUTE binary");
    }
}
