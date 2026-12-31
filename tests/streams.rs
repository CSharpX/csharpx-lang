//! Verify disposal and transfers through the generated native ABI.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

fn run(source: &str, expected: &str) {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("IO.csxx"), source).unwrap();
    for (profile, flags) in [("Debug", vec![]), ("Release", vec!["--release"])] {
        let build = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root.path())
            .args(["build", "IO.csxx"])
            .args(flags)
            .output()
            .unwrap();
        assert!(build.status.success(), "{build:?}");
        for workers in ["1", "4"] {
            let cwd = tempfile::tempdir().unwrap();
            let result = Command::new(root.path().join(format!("bin/{profile}/IO{EXE_SUFFIX}")))
                .current_dir(cwd.path())
                .env("CSXX_WORKERS", workers)
                .env("CSXX_FILE_WORKERS", "1")
                .env("CSXX_GC_STRESS", "1")
                .env_remove("CSXX_GC_STATS")
                .output()
                .unwrap();
            assert!(result.status.success(), "{profile}/{workers} {result:?}");
            assert!(result.stderr.is_empty(), "{result:?}");
            assert_eq!(result.stdout, expected.as_bytes());
        }
    }
}

#[test]
fn file_and_memory_streams_preserve_binary_data_and_positions() {
    run(
        include_str!("compatibility/match/streams.csxx"),
        "8\n-1\n8\n0\n255\n3\n42\n239\n0\n255\n4\ncanceled\n4\n",
    );
}

#[test]
fn file_flush_overloads_preserve_the_cursor_and_allow_further_io() {
    run(
        include_str!("compatibility/match/file_flush.csxx"),
        "3 3\n20\n3 3\n4 4\n40\n50\n4\n10\n1\n20\ndisposed true\ndisposed false\ndisposed\n",
    );
}

#[test]
fn durable_flush_emits_both_native_calls_and_checks_for_failures() {
    // Readback alone cannot distinguish an ordinary flush from a disk sync.
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("Sync.csxx"),
        r#"using System.IO; using var file = File.Create("data.bin"); file.Flush(true);"#,
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root.path())
        .args(["emit-ir", "Sync.csxx"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let ir = String::from_utf8(result.stdout).unwrap();
    for operation in ["csxx_stream_flush", "csxx_stream_sync"] {
        let (_, after) = ir
            .split_once(&format!("call void @{operation}("))
            .unwrap_or_else(|| panic!("missing native call to {operation}"));
        let checked = after
            .lines()
            .take_while(|line| !line.trim_start().starts_with("br ") && !line.starts_with('}'))
            .any(|line| line.contains("@csxx_pending"));
        assert!(checked, "unchecked {operation}");
    }
}

#[test]
fn disk_flush_after_async_write_preserves_position_and_append_mode() {
    run(
        r#"using System;
using System.IO;
using System.Threading.Tasks;

File.WriteAllBytes("append.bin", [7, 8]);
await using (var file = File.Open("append.bin", FileMode.Append))
{
    await file.WriteAsync([9, 10], 0, 2);
    file.Flush(false);
    await Task.Delay(1);
    if (file.Position != 4 || file.Length != 4) return 1;
    file.Flush(true);
    file.Flush(true);
    if (file.Position != 4 || file.Length != 4) return 2;
    file.WriteByte(11);
    await file.FlushAsync();
    file.Flush(true);
    if (file.Position != 5 || file.Length != 5) return 3;
}
foreach (byte value in File.ReadAllBytes("append.bin")) Console.WriteLine(value);
return 0;"#,
        "7\n8\n9\n10\n11\n",
    );
}

#[test]
fn unambiguous_byte_parameters_supply_inline_collection_targets() {
    run(
        r#"using System;
using System.IO;
using System.Threading.Tasks;

await using (var output = File.Create("data.bin"))
{
    await output.WriteAsync([196], 0, 1);
    await output.WriteAsync([], 0, 0);
    output.Write([0, 255, default, 7], 1, 3);
}
foreach (byte value in File.ReadAllBytes("data.bin")) Console.WriteLine(value);

using var memory = new MemoryStream([7, 42]);
Console.WriteLine(memory.ReadByte());
Console.WriteLine(Packet.Pick([12], 1));
Console.WriteLine(Packet.Pick([], 1L));
static class Packet
{
    public static int Pick(byte[] bytes, int n) => bytes[0] + n;
    public static long Pick(byte[] bytes, long n) => bytes.Length + n;
}"#,
        "196\n255\n0\n7\n7\n13\n1\n",
    );
}

#[test]
fn worker_results_shared_arrays_and_submission_snapshots() {
    run(include_str!("native/streams.csxx"), "streams OK\n");
}

#[test]
fn using_resources_unwind_in_reverse_order_across_await_and_control_flow() {
    run(
        include_str!("compatibility/match/using.csxx"),
        "start\nexpression\ninner\nouter\nfailure\ncaught\nloop0\nloop1\nreturn\n42\nend\n",
    );
}

#[test]
fn open_failures_and_invalid_ranges_do_not_corrupt_existing_data() {
    run(
        r#"using System;
using System.IO;
using System.Threading.Tasks;
try { using var f = File.OpenRead("missing"); return 1; }
catch (FileNotFoundException e) {}
File.WriteAllBytes("a", [1, 2, 3]);
try { File.WriteAllBytes("a", null); return 2; }
catch (ArgumentNullException e) {}
try { File.WriteAllBytesAsync("a", null); return 3; }
catch (ArgumentNullException e) {}
try { var job = File.ReadAllBytesAsync(""); return 4; }
catch (ArgumentException e) {}
try { await File.ReadAllBytesAsync("missing"); return 5; }
catch (FileNotFoundException e) {}
if (File.ReadAllBytes("a").Length != 3) return 6;
using (var original = File.OpenRead("a"))
{
    try { original.Read(new byte[1], 1, 2147483647); return 7; }
    catch (ArgumentException e) {}
    try { original.Read(new byte[1], -1, 1); return 8; }
    catch (ArgumentOutOfRangeException e) {}
    try { original.CopyTo(null); return 9; }
    catch (ArgumentNullException e) {}
    if (original.Position != 0) return 10;
}
var data = new byte[] { 7, 8 };
using (var fixedSize = new MemoryStream(data))
{
    fixedSize.WriteByte(255);
    try { fixedSize.Write(new byte[2], 0, 2); return 11; }
    catch (NotSupportedException e) {}
    if (fixedSize.Position != 1 || data[0] != 255 || data[1] != 8) return 12;
    byte[] copy = fixedSize.ToArray();
    copy[1] = 9;
    if (data[1] != 8) return 13;
}
await File.WriteAllBytesAsync("a", []);
if ((await File.ReadAllBytesAsync("a")).Length != 0) return 14;
Console.WriteLine("OK");
return 0;"#,
        "OK\n",
    );
}

#[test]
fn invalid_resource_types_and_argument_shapes_are_diagnosed() {
    let root = tempfile::tempdir().unwrap();
    for (program, expected) in [
        (
            include_str!("compatibility/reject/file_flush_type.csxx"),
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/file_flush_extra.csxx"),
            "CSXX2008",
        ),
        (
            include_str!("compatibility/reject/file_flush_stream.csxx"),
            "CSXX2008",
        ),
        (
            include_str!("compatibility/reject/file_flush_memory.csxx"),
            "CSXX2008",
        ),
        (
            include_str!("compatibility/reject/using_assignment.csxx"),
            "CSXX2010",
        ),
        (
            include_str!("compatibility/reject/using_type.csxx"),
            "CSXX2003",
        ),
        ("using var x = 1;", "CSXX2003"),
        (
            "using System; using System.IO; await using IDisposable x = new MemoryStream();",
            "System.IAsyncDisposable",
        ),
        (
            "using System.IO; File.WriteAllBytes(\"x\", new int[1]);",
            "CSXX2003",
        ),
        (
            "using System.IO; await new MemoryStream().WriteAsync([256], 0, 1);",
            "CSXX2009",
        ),
        (
            "using System.IO; int n = 123; new MemoryStream().Write([n], 0, 1);",
            "CSXX2003",
        ),
        (
            "using System.IO; new MemoryStream().Write(new[] { 1 }, 0, 1);",
            "CSXX2003",
        ),
        (
            include_str!("compatibility/reject/ambiguous_collection.csxx"),
            "CSXX2008",
        ),
        (
            "P.Run([1], null); class P { public static void Run(byte[] x, P y) {} public static void Run(byte[] x, string y) {} }",
            "ambiguous call",
        ),
        ("using System.IO; File.OpenRead().Close();", "CSXX2008"),
        (
            "using System.IO; var f = new FileStream(\"x\", 1);",
            "use File.OpenRead",
        ),
        (
            "using System.IO; new MemoryStream().Read(new int[1], 0, 1);",
            "CSXX2003",
        ),
        (
            "using System.IO; using var f = new MemoryStream(); f.WriteByte(256);",
            "CSXX2009",
        ),
    ] {
        fs::write(root.path().join("Bad.csxx"), program).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root.path())
            .args(["check", "Bad.csxx"])
            .output()
            .unwrap();
        assert!(!result.status.success(), "{program}");
        let err = String::from_utf8_lossy(&result.stderr);
        assert!(err.contains(expected), "{program}\n{err}");
    }
}

#[test]
fn binary_io_matches_primitive_bits_utf8_length_prefixes_and_eof() {
    run(
        include_str!("compatibility/match/binary_io.csxx"),
        "91\n8001FFFFFFFF0F80808080808080808001FFFFFFFFFFFFFFFF7F10E58F82E695B02EE284AACEB1F09F91A800F0FEFEFFFFFFE8030000FFFFFFFF52B8443BB0E03AF2FFFFFFFFFFFFFFFF0101FF000000801000E0CDAB91F87F0C0D\n128\n-1\n-9223372036854775808\n9223372036854775807\n参数.Kα👨\n0\n240\n-2\n-2\n65535\n1000\n4294967295\n-992233720368547758\n18446744073709551615\nTrue\n65281\n-2147483648\n9221280404120535056\n2\n13\nend\nTrue\noverflow\ntext\nFalse\nTrue\n258\nshort\noverflow64\n",
    );
}

#[test]
fn partial_binary_reads_resume_and_leave_open_is_explicit() {
    run(
        r#"
using System;
using System.IO;
using System.Text;

var shortReads = new Fragments();
var reader = new BinaryReader(shortReads, Encoding.UTF8, true);
Console.WriteLine(reader.ReadInt32());
Console.WriteLine(reader.ReadString());
Console.WriteLine(reader.ReadBytes(2100000000).Length);
reader.Dispose();
try { reader.ReadBytes(1); }
catch (ObjectDisposedException error) { Console.WriteLine("disposed"); }
Console.WriteLine(shortReads.CanRead);
shortReads.Dispose();

using (var f = File.Create("data.bin"))
{
    using (var w = new BinaryWriter(f, Encoding.UTF8, true))
    {
        w.Write(1.25);
        w.Write("✓");
    }
    f.Position = 0;
    using (var r = new BinaryReader(f))
    {
        Console.WriteLine(r.ReadDouble());
        Console.WriteLine(r.ReadString());
    }
    Console.WriteLine(f.CanRead);
}
class Fragments : Stream
{
    private byte[] raw = new byte[] { 1,2,3,4,3,0xe2,0x9c,0x93,5,6,7 };
    private int index;
    public Fragments() { CanRead = true; }
    public override int Read(byte[] buffer, int offset, int count) {
        if (index == raw.Length || count == 0) return 0;
        buffer[offset] = raw[index++];
        return 1;
    }
    public override void Write(byte[] buffer, int offset, int count) {
        throw new NotSupportedException();
    }
    public override void Flush() {}
}
"#,
        "67305985\n✓\n3\ndisposed\nTrue\n1.25\n✓\nFalse\n",
    );
}

#[test]
fn buffer_offsets_are_bytes_and_overlaps_use_memmove() {
    run(
        include_str!("compatibility/match/buffer_blit.csxx"),
        "True\nTrue\n2\n255\n444433221100776655FFFFFF\n44332211008B6655FFFFFFFF\n13124\n-29952\n-1\n44332211008B6655FFFF13FF\n12\n14\n10\n16\n3500C07F0000008000005040\nnull\nrange\nnegative\nlength\ntoo long\nHalf\ndecimal\nmanaged\nstruct\n3500C07F0000008000005040\n",
    );
}

#[test]
fn wide_byte_offsets_preserve_reduced_bits_and_check_both_pool_owners() {
    run(
        r#"
using System;
using System.Buffers;
using CSharpX;

byte[] payload = { 0,128,1,124,85,255,1,0 };
var halves = new Half[4];
var bf = new BFloat16[4];
Buffer.BlockCopy64(payload, 0L, halves, 0L, 8);
Buffer.BlockCopy64(halves, 0L, bf, 0L, 8);
byte[] result = new byte[8];
Buffer.BlockCopy64(bf, 0L, result, 0L, 8);
Console.WriteLine(Convert.ToHexString(result));
try { Buffer.BlockCopy64(payload, long.MaxValue, halves, 0L, 1); }
catch (ArgumentException error) { Console.WriteLine("source"); }
try { Buffer.BlockCopy64(halves, 0L, result, 4294967297L, 1); }
catch (ArgumentException error) { Console.WriteLine("destination"); }
try { Buffer.BlockCopy64(halves, 0L, result, -1L, 0); }
catch (ArgumentOutOfRangeException error) { Console.WriteLine("negative"); }
var pool = ArrayPool<byte>.Shared;
var lease = pool.Rent(8);
pool.Return(lease);
try { Buffer.BlockCopy64(lease, 0L, result, 0L, 1); }
catch (ObjectDisposedException error) { Console.WriteLine("read"); }
try { Buffer.BlockCopy64(result, 0L, lease, 0L, 1); }
catch (ObjectDisposedException error) { Console.WriteLine("write"); }
Console.WriteLine(Convert.ToHexString(result));
"#,
        "0080017C55FF0100\nsource\ndestination\nnegative\nread\nwrite\n0080017C55FF0100\n",
    );
}
