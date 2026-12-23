"""Check monotonic elapsed time, timer rearming and cancellation under bounded load."""
import argparse
from math import ceil
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

PROGRAM = """using System;
using System.Diagnostics;
using System.Threading;
using System.Threading.Tasks;

if (Stopwatch.Frequency != 1000000000L) return 1;
var source = new CancellationTokenSource();
var far = Task.Delay(120000, source.Token);
for (int i = 0; i < 256; ++i) {
    long before = Stopwatch.GetTimestamp();
    await Task.Delay(1);
    Console.WriteLine(Stopwatch.GetTimestamp() - before);
}
if (far.IsCompleted) return 2;
source.Cancel();
try { await far; return 3; }
catch (OperationCanceledException cancelled) {}
for (int round = 0; round < 8; ++round) {
    var next = new CancellationTokenSource();
    var root = Task.Delay(30000, next.Token);
    var later = Task.Delay(60000, next.Token);
    await Task.Delay(1);
    next.Cancel();
    try { await Task.WhenAll(root, later); return 4; }
    catch (OperationCanceledException cancelled) {}
    var timers = new Task[48];
    long start = Stopwatch.GetTimestamp();
    for (int j = 0; j < timers.Length; ++j) timers[j] = Task.Delay(7 - j % 7);
    await Task.WhenAll(timers);
    if (Stopwatch.GetTimestamp() - start < 7000000L) return 5;
}
return 0;
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    with TemporaryDirectory(prefix="CSharpX timers ") as folder:
        root = Path(folder)
        program = root / "Deadlines.csxx"
        for invalid in ("Stopwatch.Frequency = 1000L;", "Stopwatch.GetTimestamp(1);",
                        "var bad = new Stopwatch(1);"):
            program.write_text("using System.Diagnostics;\n" + invalid, encoding="utf-8")
            result = subprocess.run([compiler, "check", program], cwd=root, capture_output=True,
                                    timeout=30)
            if result.returncode != 1 or b"CSXX2" not in result.stderr:
                raise RuntimeError(f"Expected a type error for {invalid} {result.stderr!r}")
        program.write_text(PROGRAM, encoding="utf-8")
        subprocess.run([compiler, "build", program, "--release"], check=True, cwd=root, timeout=90)
        app = root / "bin/Release" / ("Deadlines.exe" if os.name == "nt" else "Deadlines")
        for workers, stress in (("1", "0"), ("4", "0"), ("4", "1")):
            output = subprocess.check_output([app], timeout=45, cwd=root, text=True,
                                             env=dict(os.environ, CSXX_WORKERS=workers, CSXX_GC_STRESS=stress))
            ns = sorted(map(int, output.splitlines()))
            if len(ns) != 256 or ns[0] < 1_000_000:
                raise RuntimeError(f"Unexpected timer count or early deadline: {len(ns)} {ns[:5]}")
            print(f"Delay(1) {workers} workers, stress={stress}, n={len(ns)}, "
                  f"min={ns[0]/1e6:.3f} p50={ns[127]/1e6:.3f} "
                  f"p99={ns[ceil(len(ns)*.99)-1]/1e6:.3f} max={ns[-1]/1e6:.3f} ms")


if __name__ == "__main__":
    main()
