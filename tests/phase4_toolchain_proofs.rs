use serde_json::Value;
use std::{
    env, fs,
    io::ErrorKind,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::tempdir;

fn csxx_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_csxx"))
}

fn z3_available() -> bool {
    match Command::new("z3").arg("-version").output() {
        Ok(out) => out.status.success(),
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        Err(e) => panic!("failed to probe z3: {e}"),
    }
}

fn trace_events(result: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&result.stderr)
        .lines()
        .filter_map(|line| line.strip_prefix("csxx-trace "))
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect()
}

#[test]
fn order_independent_and_line_shift_resilient_body_cache() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let cache_dir = root.join("cache");

    fs::write(
        root.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <LangVersion>14.0</LangVersion>
  </PropertyGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        root.join("Program.csxx"),
        r#"using System;

class Program
{
    static void Main()
    {
        Console.WriteLine(MathOps.Gamma(10));
    }
}
"#,
    )
    .unwrap();

    let math_v1 = r#"static class MathOps
{
    public static int Alpha(int x) => x * 3 + 1;

    public static int Beta(int x) => Alpha(x) + 7;

    public static int Gamma(int x) => Beta(x) * 2 - Alpha(1);
}
"#;
    fs::write(root.join("MathOps.csxx"), math_v1).unwrap();

    let emit_cached = || {
        let out = Command::new(csxx_bin())
            .current_dir(root)
            .env("CSXX_CACHE_DIR", &cache_dir)
            .env("CSXX_BUILD_TRACE", "1")
            .arg("emit-ir")
            .output()
            .unwrap();
        assert!(out.status.success(), "emit-ir failed: {out:?}");
        out
    };
    let emit_uncached = || {
        let out = Command::new(csxx_bin())
            .current_dir(root)
            .arg("--no-cache")
            .arg("emit-ir")
            .output()
            .unwrap();
        assert!(out.status.success(), "--no-cache emit-ir failed: {out:?}");
        out
    };

    // 1. Cold build populates the body cache.
    let cold = emit_cached();
    let cold_events = trace_events(&cold);
    assert!(
        cold_events
            .iter()
            .any(|e| e["stage"] == "bodies" && e["status"] == "miss"),
        "expected cold bodies miss: {cold_events:?}"
    );

    // 2. Shift every method in MathOps.csxx down by 20 comment lines without changing any body.
    let mut prefix = String::new();
    for i in 0..20 {
        prefix.push_str(&format!("// header padding line {i}\n"));
    }
    fs::write(root.join("MathOps.csxx"), format!("{prefix}{math_v1}")).unwrap();

    let shifted = emit_cached();
    let shifted_events = trace_events(&shifted);
    assert!(
        shifted_events
            .iter()
            .any(|e| e["stage"] == "bodies" && e["status"] == "hit"),
        "expected full bodies hit after line shift: {shifted_events:?}"
    );
    assert_eq!(
        shifted.stdout,
        emit_uncached().stdout,
        "line-shifted cached IR must match fresh --no-cache IR byte-for-byte"
    );

    // 3. Reorder Alpha, Beta, Gamma inside MathOps.csxx so their HIR function IDs permute.
    let math_reordered = r#"static class MathOps
{
    public static int Gamma(int x) => Beta(x) * 2 - Alpha(1);

    public static int Alpha(int x) => x * 3 + 1;

    public static int Beta(int x) => Alpha(x) + 7;
}
"#;
    fs::write(root.join("MathOps.csxx"), math_reordered).unwrap();

    let reordered = emit_cached();
    let reordered_events = trace_events(&reordered);
    assert!(
        reordered_events
            .iter()
            .any(|e| e["stage"] == "bodies" && e["status"] == "hit"),
        "expected full bodies hit after method reordering: {reordered_events:?}"
    );
    assert_eq!(
        reordered.stdout,
        emit_uncached().stdout,
        "reordered cached IR must remap call indices to match --no-cache IR byte-for-byte"
    );

    let run = Command::new(csxx_bin())
        .current_dir(root)
        .env("CSXX_CACHE_DIR", &cache_dir)
        .arg("run")
        .output()
        .unwrap();
    assert!(run.status.success(), "csxx run failed: {run:?}");
    // Alpha(10) = 31, Beta(10) = 38, Alpha(1) = 4, Gamma(10) = 76 - 4 = 72.
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "72");
}

#[test]
fn precompiled_csxxlib_bundle_and_reference() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let lib_dir = root.join("FastCodec");
    let app_dir = root.join("App");
    fs::create_dir_all(&lib_dir).unwrap();
    fs::create_dir_all(&app_dir).unwrap();

    fs::write(
        lib_dir.join("FastCodec.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Library</OutputType>
    <LangVersion>14.0</LangVersion>
    <ImplicitUsings>enable</ImplicitUsings>
  </PropertyGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        lib_dir.join("Codec.csxx"),
        r#"namespace FastCodec;

public interface IScorable
{
    int Score();
}

public readonly struct PacketHeader : IScorable
{
    public readonly int Magic;
    public readonly int PayloadLength;

    public PacketHeader(int magic, int payloadLength)
    {
        Magic = magic;
        PayloadLength = payloadLength;
    }

    public int TotalSize => PayloadLength + 8;

    public int Score() => (Magic ^ TotalSize) + 100;
}

public static class CodecMath
{
    public static int BestScore<T>(T a, T b) where T : struct, IScorable
        => a.Score() >= b.Score() ? a.Score() : b.Score();
}
"#,
    )
    .unwrap();

    let build_lib = Command::new(csxx_bin())
        .current_dir(&lib_dir)
        .args(["build", "--release", "--emit-csxxlib", "--print-path"])
        .output()
        .unwrap();
    assert!(
        build_lib.status.success(),
        "emit-csxxlib failed: {build_lib:?}"
    );
    let lib_path = PathBuf::from(String::from_utf8_lossy(&build_lib.stdout).trim());
    assert!(lib_path.is_file(), "missing .csxxlib at {lib_path:?}");
    let raw = fs::read(&lib_path).unwrap();
    assert_eq!(&raw[..8], b"CSXXLIB1");
    let meta_len = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
    let bc_off = 12 + meta_len;
    let bc_len = u64::from_le_bytes(raw[bc_off..bc_off + 8].try_into().unwrap()) as usize;
    assert!(bc_len > 16);
    let bc_magic = &raw[bc_off + 8..bc_off + 12];
    assert!(
        bc_magic == b"BC\xc0\xde" || bc_magic == [0xde, 0xc0, 0x17, 0x0b],
        "expected valid LLVM bitcode magic inside .csxxlib, got {bc_magic:?}"
    );

    fs::write(
        app_dir.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <LangVersion>14.0</LangVersion>
    <ImplicitUsings>enable</ImplicitUsings>
  </PropertyGroup>
  <ItemGroup>
    <CsxxLibReference Include="../FastCodec/bin/Release/FastCodec.csxxlib" />
  </ItemGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        app_dir.join("Program.csxx"),
        r#"using FastCodec;

var hdr = new PacketHeader(0x50, 24);
var alt = new PacketHeader(0x01, 4);
int best = CodecMath.BestScore(hdr, alt);
Console.WriteLine($"{hdr.TotalSize}:{best}");
"#,
    )
    .unwrap();

    let run_app = Command::new(csxx_bin())
        .current_dir(&app_dir)
        .args(["run", "--release"])
        .output()
        .unwrap();
    assert!(
        run_app.status.success(),
        "running consumer of .csxxlib failed: {run_app:?}"
    );
    // TotalSize = 32 (0x20); 0x50 ^ 0x20 = 0x70 = 112; + 100 = 212.
    assert_eq!(String::from_utf8_lossy(&run_app.stdout).trim(), "32:212");
}

#[test]
fn lto_sanitizers_and_llvm_cold_fault_metadata() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let script = root.join("Bench.csxx");
    fs::write(
        &script,
        r#"using System;

class Program
{
    static int PureAdd(int a, int b) => a + b;

    static int SafeDiv(int a, int b) => a / b;

    static void Main()
    {
        Console.WriteLine(PureAdd(20, SafeDiv(44, 2)));
    }
}
"#,
    )
    .unwrap();

    let ir_out = Command::new(csxx_bin())
        .args(["emit-ir", script.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(ir_out.status.success(), "emit-ir failed: {ir_out:?}");
    let ir = String::from_utf8_lossy(&ir_out.stdout);
    assert!(
        ir.contains(") nounwind {"),
        "expected proven non-throwing functions to carry `nounwind` in Release IR:\n{ir}"
    );
    assert!(
        ir.contains(", !prof !0") && ir.contains("!\"branch_weights\", i32 1, i32 2000"),
        "expected cold runtime fault guards to carry `!prof` branch weights:\n{ir}"
    );

    let lto_run = Command::new(csxx_bin())
        .args([
            "run",
            "--release",
            "--lto",
            "thin",
            script.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(lto_run.status.success(), "ThinLTO run failed: {lto_run:?}");
    assert_eq!(String::from_utf8_lossy(&lto_run.stdout).trim(), "42");

    let ubsan_run = Command::new(csxx_bin())
        .args(["run", "--sanitize", "undefined", script.to_str().unwrap()])
        .output()
        .unwrap();
    if ubsan_run.status.success() {
        assert_eq!(String::from_utf8_lossy(&ubsan_run.stdout).trim(), "42");
    } else {
        let out = String::from_utf8_lossy(&ubsan_run.stdout);
        let err = String::from_utf8_lossy(&ubsan_run.stderr);
        assert!(
            cfg!(windows) && (err.contains("clang_rt") || out.contains("clang_rt")),
            "UBSan run failed: {ubsan_run:?}"
        );
    }
}

#[test]
fn coverage_guided_fuzzer_discovers_crash_and_replays_reproducer() {
    let temp = tempdir().unwrap();
    let root = temp.path();

    let buggy = root.join("BuggyParser.csxx");
    fs::write(
        &buggy,
        r#"using System;

static class BuggyParser
{
    [FuzzTarget]
    public static void FuzzPacket(ReadOnlySpan<byte> data)
    {
        if (data.Length >= 4)
        {
            if (data[0] == (byte)'C')
            {
                if (data[1] == (byte)'S')
                {
                    if (data[2] == (byte)'X')
                    {
                        if (data[3] == (byte)'!')
                        {
                            throw new InvalidOperationException("triggered magic crash");
                        }
                    }
                }
            }
        }
    }
}
"#,
    )
    .unwrap();

    let artifacts = root.join("artifacts");
    let corpus = root.join("corpus");
    let fuzz_out = Command::new(csxx_bin())
        .args([
            "fuzz",
            buggy.to_str().unwrap(),
            "--runs",
            "20000",
            "--max-len",
            "16",
            "--seed",
            "1337",
            "--artifacts",
            artifacts.to_str().unwrap(),
            "--corpus",
            corpus.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        fuzz_out.status.code(),
        Some(77),
        "expected csxx fuzz to find the magic crash (exit 77), got {:?}\nstderr:\n{}",
        fuzz_out.status,
        String::from_utf8_lossy(&fuzz_out.stderr)
    );

    let crashes: Vec<PathBuf> = fs::read_dir(&artifacts)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("crash-"))
        })
        .collect();
    assert_eq!(
        crashes.len(),
        1,
        "expected one saved crash-* reproducer in {artifacts:?}, stderr:\n{}",
        String::from_utf8_lossy(&fuzz_out.stderr)
    );
    let crash_bytes = fs::read(&crashes[0]).unwrap();
    assert!(
        crash_bytes.len() >= 4 && &crash_bytes[..4] == b"CSX!",
        "expected crash reproducer to start with b\"CSX!\", got {crash_bytes:?}"
    );

    // Deterministic single-file replay via --repro must reproduce the crash immediately.
    let replay = Command::new(csxx_bin())
        .args([
            "fuzz",
            buggy.to_str().unwrap(),
            "--repro",
            crashes[0].to_str().unwrap(),
            "--artifacts",
            root.join("repro_artifacts").to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        !replay.status.success(),
        "expected --repro to reproduce the crash: {replay:?}"
    );

    // A safe fuzz target must complete N runs and exit 0.
    let clean = root.join("SafeParser.csxx");
    fs::write(
        &clean,
        r#"using System;

static class SafeParser
{
    [FuzzTarget]
    public static void FuzzChecksum(ReadOnlySpan<byte> data)
    {
        int acc = 0;
        for (int i = 0; i < data.Length; i++)
        {
            acc = (acc * 31) ^ data[i];
        }
        if (acc == 0x7fffffff && data.Length < 0)
        {
            throw new Exception("unreachable");
        }
    }
}
"#,
    )
    .unwrap();
    let clean_out = Command::new(csxx_bin())
        .args([
            "fuzz",
            clean.to_str().unwrap(),
            "--runs",
            "600",
            "--max-len",
            "32",
            "--seed",
            "99",
        ])
        .output()
        .unwrap();
    assert!(
        clean_out.status.success(),
        "expected clean fuzz target to succeed: {clean_out:?}"
    );
}

#[test]
fn formal_verification_structs_invariants_spans_and_bare_metal() {
    if !z3_available() {
        eprintln!("skipping Phase 4 Z3 proof execution because z3 is not on PATH");
        return;
    }

    let temp = tempdir().unwrap();
    let root = temp.path();

    // 1. Value structs + automatic [Invariant] assumption on inputs & obligation on outputs + Span<T> bounds & slice aliasing.
    let valid_proof = root.join("VerifiedSystems.csxx");
    fs::write(
        &valid_proof,
        r#"using System;

[Invariant(nameof(IsValid))]
public readonly struct Percentage
{
    public readonly int Value;

    public Percentage(int value)
    {
        Value = value;
    }

    public static bool IsValid(Percentage p) => p.Value >= 0 && p.Value <= 100;

    [Requires(nameof(BoundedInput))]
    [Ensures(nameof(ClampedExact))]
    public static Percentage Clamp(int raw)
    {
        int v = raw < 0 ? 0 : (raw > 100 ? 100 : raw);
        return new Percentage(v);
    }

    static bool BoundedInput(int raw) => raw >= -10000 && raw <= 10000;
    static bool ClampedExact(int raw, Percentage res) =>
        (raw >= 0 && raw <= 100) ? res.Value == raw : true;
}

static class SpanProofs
{
    // No explicit [Requires] on p needed: Percentage's [Invariant] guarantees 0 <= p.Value <= 100,
    // and returning Percentage automatically proves 0 <= result.Value <= 100!
    [Ensures(nameof(HalfBounded))]
    public static Percentage Halve(Percentage p) => new Percentage(p.Value / 2);

    static bool HalfBounded(Percentage p, Percentage res) => res.Value <= 50 && res.Value <= p.Value;

    [Requires(nameof(AtLeastFourBytes))]
    [Ensures(nameof(SliceAliasesOriginal))]
    public static byte SecondByteViaSlice(ReadOnlySpan<byte> packet)
    {
        ReadOnlySpan<byte> payload = packet.Slice(1, 3);
        return payload[0];
    }

    static bool AtLeastFourBytes(ReadOnlySpan<byte> packet) => packet.Length >= 4;
    static bool SliceAliasesOriginal(ReadOnlySpan<byte> packet, byte res) => res == packet[1];

    [Requires(nameof(SmallPair))]
    [Ensures(nameof(StackSumMatches))]
    public static int ScratchStackSpan(int a, int b)
    {
        Span<int> scratch = stackalloc int[2];
        scratch[0] = a;
        scratch[1] = b;
        return scratch[0] + scratch[1];
    }

    static bool SmallPair(int a, int b) => a >= -1000 && a <= 1000 && b >= -1000 && b <= 1000;
    static bool StackSumMatches(int a, int b, int res) => res == a + b;
}
"#,
    )
    .unwrap();

    let ok = Command::new(csxx_bin())
        .args(["prove", valid_proof.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "expected struct + invariant + span proof to pass:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8_lossy(&ok.stdout);
    assert!(stdout.contains("Verified Percentage.Clamp"));
    assert!(stdout.contains("Verified SpanProofs.Halve"));
    assert!(stdout.contains("Verified SpanProofs.SecondByteViaSlice"));
    assert!(stdout.contains("Verified SpanProofs.ScratchStackSpan"));

    // 2. Broken struct return violating [Invariant] must be rejected with CSXX4003 counterexample.
    let bad_inv = root.join("BadInvariant.csxx");
    fs::write(
        &bad_inv,
        r#"using System;

[Invariant(nameof(IsValid))]
public readonly struct Percentage
{
    public readonly int Value;
    public Percentage(int value) { Value = value; }
    public static bool IsValid(Percentage p) => p.Value >= 0 && p.Value <= 100;
}

static class BadFactory
{
    [Ensures(nameof(AnyResult))]
    public static Percentage OverflowPercent(Percentage p) => new Percentage(p.Value + 1);
    static bool AnyResult(Percentage p, Percentage r) => true;
}
"#,
    )
    .unwrap();
    let bad_inv_out = Command::new(csxx_bin())
        .args(["prove", bad_inv.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!bad_inv_out.status.success());
    let bad_inv_err = String::from_utf8_lossy(&bad_inv_out.stderr);
    assert!(
        bad_inv_err.contains("CSXX4003")
            && bad_inv_err.contains("struct invariant Percentage.IsValid"),
        "expected struct invariant counterexample, got:\n{bad_inv_err}"
    );

    // 3. Out-of-bounds ReadOnlySpan<byte> access at large length (testing unbounded length soundness!) must fail with CSXX4003.
    let bad_span = root.join("BadSpan.csxx");
    fs::write(
        &bad_span,
        r#"using System;

static class BadSpan
{
    [Requires(nameof(HasTwo))]
    [Ensures(nameof(Trivial))]
    public static byte OutOfBoundsAtHundred(ReadOnlySpan<byte> data)
        => data.Length == 100 ? data[100] : data[0];

    static bool HasTwo(ReadOnlySpan<byte> data) => data.Length >= 2;
    static bool Trivial(ReadOnlySpan<byte> data, byte r) => true;
}
"#,
    )
    .unwrap();
    let bad_span_out = Command::new(csxx_bin())
        .args(["prove", bad_span.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!bad_span_out.status.success());
    let bad_span_err = String::from_utf8_lossy(&bad_span_out.stderr);
    assert!(
        bad_span_err.contains("CSXX4003") && bad_span_err.contains("span index in bounds"),
        "expected span index out-of-bounds counterexample at Length=100, got:\n{bad_span_err}"
    );

    // 4. Bare-metal Kernel profile verification via `csxx prove --bare-metal`.
    let bare_proof = root.join("KernelReg.csxx");
    fs::write(
        &bare_proof,
        r#"static class MmioBits
{
    [Ensures(nameof(PreservesUnmaskedAndSetsAlign))]
    public static uint AlignPage4K(uint addr) => addr & ~0xFFFu;

    static bool PreservesUnmaskedAndSetsAlign(uint addr, uint aligned)
        => (aligned & 0xFFFu) == 0u && aligned <= addr;
}
"#,
    )
    .unwrap();
    let bare_ok = Command::new(csxx_bin())
        .args(["prove", "--bare-metal", bare_proof.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        bare_ok.status.success(),
        "csxx prove --bare-metal failed: {bare_ok:?}"
    );
}
