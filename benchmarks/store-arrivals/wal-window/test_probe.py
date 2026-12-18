"""Check the staged writer against synthetic timing, rollback and durable reopen tests."""

import argparse
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import probe

ROOT = Path(__file__).resolve().parents[3]
EXTRA = """
var band = new CommitWindow(false);
var queued = Channel.CreateBounded<string>(18);
for (int i = 0; i < 6; i++) queued.Writer.TryWrite("command");
for (int i = 0; i < 15; i++) band.Committed(now - 2 * ms, now, 3, true);
if (band.ShouldWait(queued.Reader, 16, now)) return 81;
band.Committed(now - 2 * ms, now, 3, true);
if (!band.ShouldWait(queued.Reader, 16, now)) return 82;
if (band.ShouldWait(queued.Reader, 16, now + 50 * ms)) return 83;
if (band.ShouldWait(queued.Reader, 3, now)) return 84;
if (band.ShouldWait(pending.Reader, 16, now)) return 85;
for (int i = 0; i < 9; i++) queued.Writer.TryWrite("command");
if (band.ShouldWait(queued.Reader, 16, now)) return 86;
for (int i = 0; i < 9; i++) queued.Reader.TryRead(out var part);
band.Committed(now - 2 * ms, now, 12, true);
if (band.ShouldWait(queued.Reader, 16, now)) return 87;
long later = now + 51 * ms;
band.Committed(later - 2 * ms, later, 3, true);
if (!band.ShouldWait(queued.Reader, 16, later)) return 88;
for (int i = 0; i < 4; i++) band.Committed(later - ms, later, 3, true);
if (!band.ShouldWait(queued.Reader, 16, later)) return 89;
band.Committed(later - ms, later, 3, true);
if (band.ShouldWait(queued.Reader, 16, later)) return 90;
"""


def check(compiler, delay):
    original = (ROOT / "examples/StoreApi/Notes.csxx").read_text(encoding="utf-8")
    program = (ROOT / "tests/native/store_writer.csxx").read_text(encoding="utf-8")
    anchor = "long now = Stopwatch.Frequency;"
    with TemporaryDirectory(prefix="CSharpX WAL ") as tmp:
        project = probe.stage(Path(tmp) / "trial", delay)
        edited = (project / "Notes.csxx").read_text(encoding="utf-8")
        extra = EXTRA
        if delay == 1:
            edited = edited.replace("await Task.Delay(window.DelayMilliseconds());", "await Task.Delay(2);")
            extra += """
if (band.DelayMilliseconds() != 1) return 91;
for (int i = 0; i < 16; i++) band.Committed(later - 3 * ms, later, 3, true);
if (!band.ShouldWait(queued.Reader, 16, later) || band.DelayMilliseconds() != 2) return 92;
"""
        if (program.count(anchor) != 1 or edited == original or
                edited.split("static class Notes", 1)[1] != original.split("static class Notes", 1)[1]):
            raise ValueError("Unexpected writer or test change")
        (project / "Program.csxx").write_bytes(program.replace(anchor, anchor + extra).encode())
        subprocess.run([compiler.resolve(), "run", project, "--release"], cwd=tmp, check=True, timeout=120)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    compiler = parser.parse_args().compiler
    for delay in (1, 2):
        check(compiler, delay)
