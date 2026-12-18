"""Test append admission boundaries, savepoints and crash-safe reopen on a private database."""

import argparse
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import stage

CASES = """
var append = new AppendWindow();
var incoming = Channel.CreateBounded<string>(18);
for (int i = 0; i < 6; i++) incoming.Writer.TryWrite("part");
for (int i = 0; i < 15; i++) append.Committed(now - 2 * ms, now, 3, true);
if (append.ShouldWait(incoming.Reader, 16, now)) return 101;
append.Committed(now - 2 * ms, now, 3, true);
if (!append.ShouldWait(incoming.Reader, 16, now)) return 102;
if (append.ShouldWait(pending.Reader, 16, now)) return 103;
if (append.ShouldWait(incoming.Reader, 3, now)) return 104;
if (append.ShouldWait(incoming.Reader, 16, now + 50 * ms)) return 105;
for (int i = 0; i < 9; i++) incoming.Writer.TryWrite("part");
if (append.ShouldWait(incoming.Reader, 16, now)) return 106;
for (int i = 0; i < 9; i++) incoming.Reader.TryRead(out var part);
append.Waited(ms, false);
for (int i = 0; i < 64; i++)
    if (append.ShouldWait(incoming.Reader, 16, now)) return 107;
if (!append.ShouldWait(incoming.Reader, 16, now)) return 108;
append.Committed(now - 50 * ms, now, 3, true);
if (append.ShouldWait(incoming.Reader, 16, now)) return 109;
for (int i = 0; i < 16; i++) append.Committed(now - 2 * ms, now, 3, true);
append.Reset();
if (append.ShouldWait(incoming.Reader, 16, now)) return 110;
for (int i = 0; i < 16; i++) append.Committed(now - 2 * ms, now, 3, true);
append.Committed(now - 2 * ms, now, 12, true);
if (append.ShouldWait(incoming.Reader, 16, now)) return 111;
for (int i = 0; i < 16; i++) append.Committed(now - 2 * ms, now, 3, true);
append.Committed(now - 2 * ms, now, 3, false);
if (append.ShouldWait(incoming.Reader, 16, now)) return 112;
"""


def check(compiler):
    source = (stage.ROOT / "tests/native/store_writer.csxx").read_text(encoding="utf-8")
    marker = "long now = Stopwatch.Frequency;"
    if source.count(marker) != 1:
        raise ValueError("Missing native writer test anchor")
    with TemporaryDirectory(prefix="append policy ") as folder:
        project = stage.stage(Path(folder) / "trial")
        (project / "Program.csxx").write_bytes(source.replace(marker, marker + CASES).encode())
        for n, stress in enumerate(("0", "1")):
            working = Path(folder) / str(n)
            working.mkdir()
            env = dict(os.environ, CSXX_WORKERS="1", CSXX_GC_STRESS=stress)
            subprocess.run([compiler.resolve(), "run", project, "--release"], cwd=working,
                           env=env, timeout=120, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    check(parser.parse_args().compiler)
