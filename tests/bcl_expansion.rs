//! Integration tests for the Official BCL Expansion Pack:
//! - `System.Random` & thread-safe zero-allocation `Random.Shared`
//! - `System.Math`, `System.MathF`, `MidpointRounding`, `float`/`double` predicates & constants, `BitConverter`
//! - Extended `System.String` & `System.Char` (`StringComparison`, `StringSplitOptions`, `new string(...)`, etc.)
//! - `System.Numerics.BitOperations`, full `System.Buffers.Binary.BinaryPrimitives`, `System.Convert`, `Stopwatch`
//! - `Queue<T>`, `Stack<T>`, `PriorityQueue<TElement, TPriority>`, expanded `List<T>` & `System.Array`
//! - `System.IO.Path`, `System.IO.Directory`, `System.IO.DirectoryInfo`, and `System.IO.File` additions

use std::{fs, process::Command};

#[test]
fn bcl_random_shared_math_mathf_floats_bitconverter_and_strings() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("BclOne.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
  </PropertyGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        dir.path().join("Program.csxx"),
        r##"using System;
using System.Threading.Tasks;

// 1. Random deterministic seeded instance + Random.Shared across concurrent tasks
var r1 = new Random(12345);
var r2 = new Random(12345);
bool deterministic = r1.Next() == r2.Next()
    && r1.Next(1000) == r2.Next(1000)
    && r1.Next(-50, 50) == r2.Next(-50, 50)
    && r1.NextInt64(1000000L) == r2.NextInt64(1000000L)
    && r1.NextDouble() == r2.NextDouble();

byte[] b1 = new byte[16];
byte[] b2 = new byte[16];
r1.NextBytes(b1);
r2.NextBytes(b2);
bool bytesMatch = true;
for (int i = 0; i < 16; i++)
{
    if (b1[i] != b2[i]) bytesMatch = false;
}

int[] deck = [1, 2, 3, 4, 5, 6, 7, 8];
r1.Shuffle(deck);
int deckSum = 0;
foreach (int card in deck) deckSum += card;

int[] picked = Random.Shared.GetItems([10, 20, 30], 5);
bool pickedValid = picked.Length == 5;
foreach (int p in picked)
{
    if (p != 10 && p != 20 && p != 30) pickedValid = false;
}

var t1 = Task.Run(() =>
{
    for (int i = 0; i < 200; i++)
    {
        int v = Random.Shared.Next(10, 20);
        if (v < 10 || v >= 20) return false;
    }
    return true;
});
var t2 = Task.Run(() => SampleSpanWorker());
bool sharedOk = (await t1) && (await t2);
Console.WriteLine($"random:{deterministic},{bytesMatch},{deckSum},{pickedValid},{sharedOk}");

static bool SampleSpanWorker()
{
    Span<byte> buf = stackalloc byte[32];
    Random.Shared.NextBytes(buf);
    double d = Random.Shared.NextDouble();
    float f = Random.Shared.NextSingle();
    return d >= 0.0 && d < 1.0 && f >= 0.0f && f < 1.0f;
}

// 2. Math, MathF, MidpointRounding, float/double predicates & constants, BitConverter
const double TwoPi = Math.Tau;
const float PiF = MathF.PI;
bool constOk = Math.Abs(TwoPi - 2.0 * Math.PI) < 1e-12 && MathF.Abs(PiF - 3.1415927f) < 1e-5f;

double trig = Math.Sin(Math.PI / 6.0) + Math.Cos(Math.PI / 3.0); // 0.5 + 0.5 = 1.0
double logs = Math.Log2(8.0) + Math.Log10(100.0) + Math.Cbrt(27.0); // 3 + 2 + 3 = 8.0
double fma = Math.FusedMultiplyAdd(3.0, 4.0, 5.0); // 17.0
bool mathBasic = Math.Abs(trig - 1.0) < 1e-9 && Math.Abs(logs - 8.0) < 1e-9 && fma == 17.0;

bool roundOk = Math.Round(2.5) == 2.0
    && Math.Round(3.5) == 4.0
    && Math.Round(2.5, MidpointRounding.AwayFromZero) == 3.0
    && Math.Round(-2.5, MidpointRounding.AwayFromZero) == -3.0
    && Math.Round(-2.5, MidpointRounding.ToZero) == -2.0
    && Math.Round(2.345, 2, MidpointRounding.AwayFromZero) == 2.35
    && Math.Round(2.5m) == 2m
    && Math.Round(2.5m, MidpointRounding.AwayFromZero) == 3m
    && Math.Floor(-2.3m) == -3m
    && Math.Ceiling(-2.3m) == -2m
    && Math.Truncate(-2.9m) == -2m;

int rem;
int quot = Math.DivRem(17, 5, out rem);
long low;
long high = Math.BigMul(3000000000L, 4000000000L, out low);
int clampVal = Math.Clamp(150, 0, 100);
int signVal = Math.Sign(-42.5) * 10 + Math.Sign(0m) + MathF.Sign(3.5f);
bool nanSignThrew = false;
try { int _ = Math.Sign(double.NaN); } catch (ArithmeticException) { nanSignThrew = true; }

bool floatPreds = double.IsNaN(double.NaN)
    && double.IsPositiveInfinity(double.PositiveInfinity)
    && double.IsNegativeInfinity(double.NegativeInfinity)
    && double.IsInfinity(double.NegativeInfinity)
    && !double.IsFinite(double.PositiveInfinity)
    && double.IsFinite(42.0)
    && float.IsNaN(float.NaN)
    && float.IsFinite(MathF.Sqrt(16.0f));

long bits = BitConverter.DoubleToInt64Bits(1.0);
double backD = BitConverter.Int64BitsToDouble(bits);
byte[] iBytes = BitConverter.GetBytes(0x12345678);
int backI = BitConverter.ToInt32(iBytes, 0);
bool bitConvOk = backD == 1.0 && backI == 0x12345678 && BitConverter.IsLittleEndian;

Console.WriteLine($"math:{constOk},{mathBasic},{roundOk},{quot},{rem},{high},{clampVal},{signVal},{nanSignThrew},{floatPreds},{bitConvOk}");

// 3. Extended String & Char APIs
string rep = new string('=', 4);
string rep2 = new('*', 3);
char[] rawChars = ['_', 'A', 'b', 'C', '_'];
string sliced = new string(rawChars, 1, 3);
bool wsOk = string.IsNullOrEmpty("") && string.IsNullOrEmpty(null)
    && string.IsNullOrWhiteSpace("  \t\r\n ") && !string.IsNullOrWhiteSpace(" a ");

string cased = sliced.ToUpperInvariant() + ":" + sliced.ToLower();
string padded = "42".PadLeft(5, '0') + "/" + "hi".PadRight(4, '.');
string trimmed = "--hello--".TrimStart('-') + "|" + "--hello--".TrimEnd('-');
string edited = "helo".Insert(2, "l").Remove(4, 1).Replace('h', 'H'); // "Hel"

bool cmpOk = "Hello World".StartsWith("hello", StringComparison.OrdinalIgnoreCase)
    && "Hello World".EndsWith('d')
    && "Hello World".Contains("WORLD", StringComparison.OrdinalIgnoreCase)
    && "AbcAbc".IndexOf("abc", 1, StringComparison.OrdinalIgnoreCase) == 3
    && "AbcAbc".LastIndexOf('a', StringComparison.OrdinalIgnoreCase) == 3
    && "Rust".Equals("rUsT", StringComparison.OrdinalIgnoreCase)
    && string.Compare("alpha", "ALPHA", StringComparison.OrdinalIgnoreCase) == 0;

string[] parts = "  one , , two ; three  ".Split(
    [',', ';'],
    StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
string[] wsParts = "alpha   beta\tgamma".Split();
string joined = string.Join('|', parts) + "#" + string.Concat("X", "Y", "Z") + "#" + wsParts.Length;
bool charOk = char.IsUpper('Z') && char.ToLowerInvariant('Z') == 'z' && char.IsDigit('9');

Console.WriteLine($"str:{rep},{rep2},{wsOk},{cased},{padded},{trimmed},{edited},{cmpOk},{joined},{charOk}");
"##,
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
            stdout,
            concat!(
                "random:True,True,36,True,True\n",
                "math:True,True,True,3,2,0,100,-9,True,True,True\n",
                "str:====,***,True,ABC:abc,00042/hi..,hello--|--hello,Hell,True,one|two|three#XYZ#5,True\n",
            ),
            "release={release}"
        );
    }
}

#[test]
fn bcl_bitoperations_binaryprimitives_convert_stopwatch_collections_and_filesystem() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("BclTwo.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
  </PropertyGroup>
</Project>
"#,
    )
    .unwrap();

    fs::write(
        dir.path().join("Program.csxx"),
        r#"using System;
using System.Buffers.Binary;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Numerics;

// 1. BitOperations & BinaryPrimitives
bool bitOpsOk = BitOperations.LeadingZeroCount(1u) == 31
    && BitOperations.TrailingZeroCount(8u) == 3
    && BitOperations.PopCount(0b1011_0001u) == 4
    && BitOperations.Log2(1024u) == 10
    && BitOperations.IsPow2(64)
    && !BitOperations.IsPow2(65)
    && BitOperations.RoundUpToPowerOf2(65u) == 128u
    && BitOperations.RotateLeft(0x12345678u, 8) == 0x34567812u
    && BitOperations.RotateRight(0x34567812u, 8) == 0x12345678u
    && BitOperations.PopCount(0xFFFF_0000_0000_FFFFUL) == 32;

Span<byte> packet = stackalloc byte[16];
BinaryPrimitives.WriteUInt16BigEndian(packet.Slice(0, 2), 0x1234);
BinaryPrimitives.WriteInt32BigEndian(packet.Slice(2, 4), -1234567);
BinaryPrimitives.WriteInt64LittleEndian(packet.Slice(6, 8), 0x0102030405060708L);
bool binOk = BinaryPrimitives.ReadUInt16BigEndian(packet.Slice(0, 2)) == 0x1234
    && BinaryPrimitives.ReadInt32BigEndian(packet.Slice(2, 4)) == -1234567
    && BinaryPrimitives.ReadInt64LittleEndian(packet.Slice(6, 8)) == 0x0102030405060708L
    && BinaryPrimitives.ReverseEndianness(0x11223344u) == 0x44332211u;

// 2. Convert & Stopwatch
byte[] raw = [0xDE, 0xAD, 0xBE, 0xEF];
string b64 = Convert.ToBase64String(raw);
byte[] fromB64 = Convert.FromBase64String(b64);
string hexUp = Convert.ToHexString(fromB64);
string hexLo = Convert.ToHexStringLower(fromB64);
byte[] fromHex = Convert.FromHexString(hexLo);
bool convOk = hexUp == "DEADBEEF"
    && hexLo == "deadbeef"
    && fromHex.Length == 4 && fromHex[0] == 0xDE && fromHex[3] == 0xEF
    && Convert.ToString(42, 2) == "101010"
    && Convert.ToInt32("101010", 2) == 42
    && Convert.ToInt32(2.5) == 2
    && Convert.ToInt32(3.5) == 4
    && Convert.ToBoolean("true");

var sw = Stopwatch.StartNew();
long t0 = Stopwatch.GetTimestamp();
int spin = 0;
for (int i = 0; i < 1000; i++) spin += i;
sw.Stop();
TimeSpan elapsed = Stopwatch.GetElapsedTime(t0);
bool swOk = !sw.IsRunning && sw.ElapsedTicks >= 0 && elapsed.Ticks >= 0 && spin == 499500;
Console.WriteLine($"lowlevel:{bitOpsOk},{binOk},{convOk},{swOk}");

// 3. Queue<T>, Stack<T>, PriorityQueue<TElement, TPriority>, List<T>, Array
Queue<int> q = [10, 20, 30];
q.Enqueue(40);
int qFirst = q.Dequeue();
int[] qFiltered = q.Where(x => x >= 25).ToArray(); // [30, 40]

Stack<string> st = ["a", "b", "c"];
string stTop = st.Pop(); // "c"
string stOrder = string.Join(",", st.ToArray()); // "b,a"

var pq = new PriorityQueue<string, int>();
pq.Enqueue("low", 50);
pq.Enqueue("urgent", 1);
pq.Enqueue("medium", 10);
string pq1 = pq.Dequeue();
string pq2 = pq.Dequeue();
string pq3 = pq.Dequeue();

var list = new List<int> { 9, 3, 7, 1, 5 };
list.AddRange([8, 2, 6, 4]);
list.Sort();
int idx7 = list.BinarySearch(7);
int removedEvens = list.RemoveAll(x => x % 2 == 0);
var bigOdds = list.FindAll(x => x > 4); // [5, 7, 9]

int[] arr = [40, 10, 30, 20];
Array.Sort(arr);
int arrIdx = Array.BinarySearch(arr, 30);
Array.Reverse(arr); // [40, 30, 20, 10]
Array.Resize(ref arr, 6);
arr[4] = 5;
arr[5] = 1;
bool emptySame = Array.Empty<int>().Length == 0;

Console.WriteLine($"colls:{qFirst},{qFiltered.Length},{stTop},{stOrder},{pq1}-{pq2}-{pq3},{idx7},{removedEvens},{bigOdds.Count},{arrIdx},{arr[0]},{arr[5]},{emptySame}");

// 4. Path, Directory, DirectoryInfo, File
string workRoot = Path.Combine(Directory.GetCurrentDirectory(), "fs_sandbox");
if (Directory.Exists(workRoot)) Directory.Delete(workRoot, true);
DirectoryInfo info = Directory.CreateDirectory(Path.Combine(workRoot, "sub"));
string f1 = Path.Combine(info.FullName, "notes.txt");
string f2 = Path.ChangeExtension(f1, ".bak");

File.WriteAllLines(f1, ["line1", "line2"]);
File.AppendAllLines(f1, ["line3"]);
string[] lines = File.ReadAllLines(f1);
File.Copy(f1, f2, true);
string moved = Path.Combine(workRoot, "moved.txt");
File.Move(f2, moved, true);

string[] subTxt = Directory.GetFiles(info.FullName, "*.txt");
bool pathOk = Path.GetFileNameWithoutExtension(f1) == "notes"
    && Path.GetExtension(f1) == ".txt"
    && lines.Length == 3 && lines[2] == "line3"
    && File.Exists(moved)
    && subTxt.Length == 1;

File.Delete(moved);
Directory.Delete(workRoot, true);
bool cleaned = !Directory.Exists(workRoot);
Console.WriteLine($"fs:{pathOk},{cleaned}");
"#,
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .env("CSXX_GC_STRESS", "1")
        .arg("run")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    assert_eq!(
        stdout,
        concat!(
            "lowlevel:True,True,True,True\n",
            "colls:10,2,c,b,a,urgent-medium-low,6,4,3,2,40,1,True\n",
            "fs:True,True\n",
        )
    );
}

#[test]
fn freestanding_no_gc_supports_bitoperations_binaryprimitives_and_math() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("NoGcBcl.csxxproj"),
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
using System.Buffers.Binary;
using System.Numerics;

Span<byte> buf = stackalloc byte[8];
BinaryPrimitives.WriteUInt64BigEndian(buf, 0x0102030405060708UL);
ulong readBack = BinaryPrimitives.ReadUInt64BigEndian(buf);
int pop = BitOperations.PopCount(readBack);
double rounded = Math.Round(2.5, MidpointRounding.AwayFromZero);
bool ok = readBack == 0x0102030405060708UL
    && pop == 13
    && rounded == 3.0
    && double.IsFinite(Math.Sin(0.5))
    && BitConverter.Int64BitsToDouble(BitConverter.DoubleToInt64Bits(42.25)) == 42.25;
Console.WriteLine(ok ? 1 : 0);
"#,
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir.path())
        .args(["run", "--no-gc"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "freestanding BCL failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1");
}
