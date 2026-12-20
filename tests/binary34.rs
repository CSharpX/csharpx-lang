//! Native and scalar controls for BinaryPrimitives.ReadUInt64LittleEndian.
use std::{fs, path::Path, process::Command};

fn run(root: &Path, inline: bool, expected: &str) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["run", "Program.csxx", "--release"])
        .env("CSXX_INLINE", if inline { "1" } else { "0" })
        .env("CSXX_ARRAY_BOUNDS", "1")
        .env("CSXX_WORKERS", "2")
        .env("CSXX_GC_STRESS", "1")
        .env("CSXX_GC_STATS", "0")
        .env_remove("CSXX_GC_PROFILE")
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stderr.is_empty(),
        "{output:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        expected
    );
    fs::read_to_string(root.join("obj/Release/Program.ll")).unwrap()
}

fn direct_load(ir: &str) -> bool {
    ir.lines()
        .any(|line| line.contains("load i64, ptr") && line.ends_with(", align 1"))
}

fn calls_scalar(ir: &str) -> bool {
    ir.lines()
        .any(|line| line.contains("call i64 @csxx.") && line.contains("(%csxx.span "))
}

fn check(source: &str, expected: &str, shared: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("Program.csxx"), source).unwrap();
    let scalar = run(root, false, expected);
    assert!(!scalar.contains("@csxx_read_u64le("));
    assert!(!direct_load(&scalar));
    assert!(calls_scalar(&scalar));

    let ir = run(root, true, expected);
    assert!(
        ir.lines()
            .any(|line| line.contains("icmp sge i32") && line.ends_with(", 8"))
    );
    // The ordinary implementation still raises the exception on a short span.
    assert!(calls_scalar(&ir));
    let helper = shared || cfg!(target_endian = "big");
    assert_eq!(ir.contains("call i64 @csxx_read_u64le("), helper);
    assert_eq!(direct_load(&ir), !helper);
}

#[test]
fn each_alignment_reads_once_and_a_default_view_throws_without_a_load() {
    let data = (0_u8..15)
        .map(|i| i.wrapping_mul(73).wrapping_add(13))
        .collect::<Vec<_>>();
    let mut expected = String::new();
    for window in data.windows(8) {
        let word = u64::from_le_bytes(window.try_into().unwrap());
        expected.push_str(&format!("{word}\n"));
    }
    expected.push_str("8\nempty\n");
    check(
        r#"using System;
using System.Buffers.Binary;

byte[] data = new byte[15];
for (int i = 0; i < data.Length; i++) data[i] = (byte)(i * 73 + 13);
int offset = 0;
for (int i = 0; i < 8; i++)
    Console.WriteLine(BinaryPrimitives.ReadUInt64LittleEndian(data.AsSpan(offset++, 8)));
Console.WriteLine(offset);
ReadOnlySpan<byte> empty = default;
try { BinaryPrimitives.ReadUInt64LittleEndian(empty); }
catch (ArgumentOutOfRangeException) { Console.WriteLine("empty"); }"#,
        &expected,
        false,
    );
}

#[test]
fn unaligned_bytes_trailing_data_high_bit_and_all_short_lengths() {
    let word = u64::from_le_bytes([1, 35, 69, 103, 137, 171, 205, 239]);
    check(
        include_str!("compatibility/match/binary_u64_le.csxx"),
        &format!("{word}\n{word}\n{}\n{}\n8\n", u64::MAX, 1_u64 << 63),
        false,
    );
}

#[test]
fn a_worker_reads_the_shared_backing_bytes_and_propagates_short_faults() {
    check(
        r#"using System;
using System.Buffers.Binary;
using System.Threading.Tasks;

byte[] data = [90, 1, 35, 69, 103, 137, 171, 205, 239, 165];
var first = Task.Run(() => Reader.Word(data, 8));
Console.WriteLine(Reader.Word(data, 9));
Console.WriteLine(await first);
try { await Task.Run(() => Reader.Word(data, 7)); }
catch (ArgumentOutOfRangeException) { Console.WriteLine("short"); }
static class Reader
{
    public static ulong Word(byte[] value, int count)
    {
        return BinaryPrimitives.ReadUInt64LittleEndian(value.AsSpan(1, count));
    }
}"#,
        "17279655951921914625\n17279655951921914625\nshort\n",
        true,
    );
}

#[test]
fn native_stream_lease_requires_shared_loads_without_an_array_capture() {
    check(
        r#"using System;
using System.Buffers.Binary;
using System.IO;
using System.Threading.Tasks;

Console.WriteLine(await Transfer.Copy());
static class Transfer
{
    public static async Task<ulong> Copy()
    {
        byte[] bytes = [99, 1, 2, 3, 4, 5, 6, 7, 8];
        byte[] back = new byte[9];
        using var stream = File.Create("binary-u64-le.bin");
        var write = stream.WriteAsync(bytes, 1, 8);
        Console.WriteLine(Word(bytes));
        await write;
        stream.Position = 0;
        int n = await stream.ReadAsync(back, 1, 8);
        if (n != 8) throw new IOException("short read");
        return Word(back);
    }
    private static ulong Word(byte[] bytes)
    {
        return BinaryPrimitives.ReadUInt64LittleEndian(bytes.AsSpan(1));
    }
}"#,
        "578437695752307201\n578437695752307201\n",
        true,
    );
}
