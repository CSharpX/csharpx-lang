"""Compare TorchSharp binary records with independent .NET 10 BinaryWriter output."""
import argparse
from pathlib import Path
import shutil
import subprocess
import tempfile

from verify_compat import roslyn

ROOT = Path(__file__).resolve().parents[1]
# Keep the fixture independent of CSharpX and the library. Encode metadata
# directly, write typed primitives with BinaryWriter and include all bit
# patterns for both sixteen-bit floating types (including signaling NaNs).
REFERENCE = r"""
using System;
using System.IO;

using var stream = File.Create("reference.bin");
using var writer = new BinaryWriter(stream);
void Header(string key, int code, params int[] axes)
{
    writer.Write(key);
    writer.Write7BitEncodedInt(code);
    writer.Write7BitEncodedInt(axes.Length);
    foreach (int n in axes) writer.Write7BitEncodedInt(n);
}

writer.Write7BitEncodedInt(13);
Header("量化前", 0, 3);
writer.Write(new byte[] {0, 31, 255});
Header("signed", 1, 3);
writer.Write((sbyte)-128); writer.Write((sbyte)127); writer.Write((sbyte)-1);
Header("i16", 2, 2);
writer.Write(short.MinValue); writer.Write(short.MaxValue);
Header("i32", 3, 3);
writer.Write(int.MinValue); writer.Write(int.MaxValue); writer.Write(0);
Header("i64", 4, 2, 2);
writer.Write(long.MinValue); writer.Write(9007199254740993L);
writer.Write(-9007199254740993L); writer.Write(long.MaxValue);
Header("fp16", 5, 256, 256);
for (int i = 0; i <= ushort.MaxValue; ++i) writer.Write((ushort)i);
Header("bf16", 15, 65536);
for (int i = 0; i <= ushort.MaxValue; ++i) writer.Write((ushort)(ushort.MaxValue-i));
Header("float", 6, 2, 2);
writer.Write(0x7f812345U); writer.Write(-0.0f); writer.Write(float.NegativeInfinity); writer.Write(0.25f);
Header("double", 7, 2, 2);
writer.Write(0xfff0123456789abcUL); writer.Write(-0.0); writer.Write(double.PositiveInfinity); writer.Write(0.5);
Header("mask", 11, 2);
writer.Write(true); writer.Write(false);
Header("scalar", 4);
writer.Write(9007199254740995L);
Header("empty", 6, 128, 0, 129);
Header(new string('λ', 130), 6, 16385);
for (int i = 0; i < 16385; i++) writer.Write((float)(i - 8192));
"""

CHECK = r"""
using System;
using System.IO;
using System.Collections.Generic;
using TorchSharp;
using static TorchSharp.torch;

using var scope = NewDisposeScope();
using var model = nn.Sequential();
var entries = new Dictionary<string,Tensor>();
using (var input = new BinaryReader(File.OpenRead("reference.bin")))
{
    int n = input.Read7BitEncodedInt();
    for (int i = 0; i < n; ++i)
    {
        string key = input.ReadString();
        var value = TensorExtensionMethods.Load(input);
#if CSXX_GPU_HOST
        value = value.cuda();
#endif
        entries.Add(key,value);
        model.register_buffer(key,zeros(value.shape,dtype:value.dtype,device:value.device));
    }
    if (input.BaseStream.Position != input.BaseStream.Length) throw new Exception("Cursor");
}
if (entries["i64"][0,1].item<long>() != 9007199254740993L ||
    entries["scalar"].ndim != 0 || entries["empty"].numel() != 0 ||
    entries["量化前"][2].item<byte>() != 255 || !entries["mask"][0].item<bool>() ||
    entries["signed"][0].item<sbyte>() != -128 ||
    BitConverter.SingleToUInt32Bits(entries["float"][0,0].item<float>()) != 0x7f812345U)
    throw new Exception("Typed view");
using (var output = new BinaryWriter(File.Create("dict.bin")))
    nn.Module.save_state_dict(output, entries);
var found = new Dictionary<string,bool>();
model.load("reference.bin",loadedParameters:found);
if (found.Count != 13 || !found["bf16"]) throw new Exception("Loaded parameter names");
model.save("module.bin");
var scalar = entries["scalar"];
scalar.Save("scalar.bin");
using (var reader = new BinaryReader(File.OpenRead("scalar.bin")))
{
    var zero = tensor(0L);
    zero.Load(reader);
    if (zero.item<long>() != scalar.item<long>()) throw new Exception("Tensor path API");
}
using (var writer = new BinaryWriter(File.Create("view.bin")))
{
    tensor(new long[] {1, 2, long.MinValue, 9007199254740993L}).view(2,2).T.Save(writer);
}
var fixture = new Fixture();
fixture.get_buffer("value").fill_(9007199254740993L);
fixture.save("fixture.bin");
var restored = nn.Module.Create<Fixture>("fixture.bin");
if (restored.get_buffer("value").item<long>() != 9007199254740993L)
    throw new Exception("Module.Create");

class Fixture : torch.nn.Module
{
    public Fixture() : base("Fixture") { register_buffer("value", tensor(0L)); }
}
"""


def run(work, command):
    result = subprocess.run(command, cwd=work, capture_output=True, text=True, timeout=300)
    if result.returncode:
        raise SystemExit(f"{' '.join(map(str, command))}\n{result.stderr}\n{result.stdout}")
    return result.stdout


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--backend", default="cpu", choices=["cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3"])
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    with tempfile.TemporaryDirectory(prefix="csxx-torch-wire-") as tmp:
        work = Path(tmp)
        (work / "Program.cs").write_text(REFERENCE, encoding="utf-8")
        (work / "Program.runtimeconfig.json").write_text(
            '{"runtimeOptions":{"tfm":"net10.0","framework":{"name":"Microsoft.NETCore.App","version":"10.0.0"}}}',
            encoding="utf-8")
        run(work, [*roslyn(work), "Program.cs"])
        run(work, ["dotnet", "Program.dll"])
        expected = (work / "reference.bin").read_bytes()
        shutil.copytree(ROOT / "libraries/TorchSharp", work / "libraries/TorchSharp",
                        ignore=shutil.ignore_patterns("obj", "bin"))
        app = work / "examples/TorchMatmul"
        app.mkdir(parents=True)
        shutil.copy(ROOT / "examples/TorchMatmul/TorchMatmul.csxxproj", app)
        (app / "Program.csxx").write_text(CHECK, encoding="utf-8")
        checks = {
            "module.bin": expected, "dict.bin": expected,
            "scalar.bin": b"\x04\x00" + (9007199254740995).to_bytes(8, "little"),
            "view.bin": b"\x04\x02\x02\x02" + b"".join(
                n.to_bytes(8, "little", signed=True) for n in (1, -(1 << 63), 2, 9007199254740993)),
        }
        for label, cmd in [("native", ["run", app]), (args.backend, ["gpu", "run", app, "--backend", args.backend])]:
            for file in checks:
                (work / file).unlink(missing_ok=True)
            run(work, [compiler, *cmd, "--release"])
            for file, reference in checks.items():
                data = (work / file).read_bytes()
                if data != reference:
                    at = next((i for i, pair in enumerate(zip(data, reference)) if pair[0] != pair[1]),
                              min(len(data), len(reference)))
                    raise SystemExit(f"{label} {file} differs at byte {at} (sizes {len(data)}/{len(reference)})")
            print(f"PASS {label}: 13 tensor records, {len(expected)} bytes, module, dictionary, scalar and view")


if __name__ == "__main__":
    main()
