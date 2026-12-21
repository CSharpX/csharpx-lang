"""Test both admission policies, savepoints and recovery after writer failures."""

import argparse
import hashlib
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

import run
import stage

APPEND_CASES = """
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


RATE_CASES = """
var append = new RateWindow();
var incoming = Channel.CreateBounded<string>(36);
append.Committed(now - ms, now, 1);
for (int i = 1; i <= 9; i++)
{
    append.Committed(now + (i * 4 - 1) * ms, now + 4 * i * ms, 4);
    if (append.ShouldWait(incoming.Reader, 16, now + 4 * i * ms)) return 101;
}
now += 40 * ms;
append.Committed(now - ms, now, 4);
if (!append.ShouldWait(incoming.Reader, 16, now)) return 102;
if (append.ShouldWait(incoming.Reader, 16, now + 4 * ms)) return 103;
if (append.ShouldWait(incoming.Reader, 1, now)) return 104;
for (int i = 0; i < 15; i++) incoming.Writer.TryWrite(null);
if (!append.ShouldWait(incoming.Reader, 16, now)) return 105;
for (int i = 0; i < 3; i++) incoming.Writer.TryWrite(null);
if (append.ShouldWait(incoming.Reader, 16, now)) return 106;
if (incoming.Reader.Count != 18) return 107;
for (int i = 0; i < 18; i++) incoming.Reader.TryRead(out var unused);
append.Waited(8 * ms - 1, true);
if (!append.ShouldWait(incoming.Reader, 16, now)) return 108;
for (int j = 0; j < 2; j++)
{
    append.Waited(j == 0 ? 8 * ms : 0, j == 0);
    for (int i = 0; i < 64; i++)
        if (append.ShouldWait(incoming.Reader, 16, now)) return 109;
    if (!append.ShouldWait(incoming.Reader, 16, now)) return 110;
}
// A 400/s epoch disarms the policy. A subsequent 900/s epoch qualifies.
for (int i = 0; i < 4; i++)
{
    now += 10 * ms;
    append.Committed(now - ms, now, 4);
}
if (append.ShouldWait(incoming.Reader, 16, now)) return 111;
for (int j = 0; j < 5; j++)
{
    append.Reset();
    append.Committed(now - ms, now, 1);
    for (int i = 0; i < 4; i++)
    {
        now += 10 * ms;
        append.Committed(now - ms, now, 9);
    }
    if (!append.ShouldWait(incoming.Reader, 16, now)) return 112;
    if (j == 0) append.Committed(now - ms, now, 16);
    if (j == 1) append.Committed(now - 50 * ms, now, 4);
    if (j == 2) append.Reset();
    if (j == 3)
    {
        now += 100 * ms;
        append.Committed(now - ms, now, 4);
    }
    if (j == 4) incoming.Writer.TryWrite("1");
    if (append.ShouldWait(incoming.Reader, 16, now)) return 113;
}
if (incoming.Reader.Count != 1 || !incoming.Reader.TryRead(out var untouched) || untouched != "1")
    return 114;
append.Reset();
for (int i = 0; i < 12; i++)
{
    now += 10 * ms;
    append.Committed(now - ms, now, 12);
    if (append.ShouldWait(incoming.Reader, 16, now)) return 115;
}
"""


# Each digest pins the entire staged Notes.csxx, including GET handlers.
# Keep paired trials tied to the exact writer variants, including the
# pre-transaction wait, rollback paths, savepoints and post-COMMIT replies.
POLICIES = (
    ("B", APPEND_CASES, "23399b51991e0c54dec05189b083877744022db658e6ebc63dcf4e2b6f1b713e"),
    ("C", RATE_CASES, "94a8797ea8cbead8a036bcef3a07af9e15ec58efda55797e6769914496b33cab"),
)


def check(compiler):
    source = (stage.ROOT / "tests/native/store_writer.csxx").read_text(encoding="utf-8")
    guide = Path(__file__).with_name("README.md").read_text(encoding="utf-8").splitlines()
    marker = "long now = Stopwatch.Frequency;"
    if source.count(marker) != 1:
        raise ValueError("Missing native writer test anchor")
    with TemporaryDirectory(prefix="append policy ") as folder:
        for policy, cases, expected in POLICIES:
            if guide.count(f"| {policy} | `{expected}` |") != 1:
                raise ValueError(f"Missing or stale policy {policy} digest in the trial guide")
            root = Path(folder) / policy
            baseline, candidate = run.prepare(root, rate_window=policy == "C")
            writer = Path("examples/StoreApi/Notes.csxx")
            if candidate.name != policy or (baseline / writer).read_bytes() != (stage.ROOT / writer).read_bytes():
                raise ValueError("Wrong staged arm or changed baseline")
            digest = hashlib.sha256((candidate / writer).read_bytes()).hexdigest()
            if digest != expected:
                raise ValueError(f"Unexpected policy {policy} writer SHA-256 {digest}")
            project = (candidate / writer).parent
            (project / "Program.csxx").write_bytes(source.replace(marker, marker + cases).encode())
            subprocess.run([compiler.resolve(), "build", project, "--release", "--no-cache"],
                           cwd=root, timeout=150, check=True)
            app = project / "bin/Release" / ("StoreApi.exe" if os.name == "nt" else "StoreApi")
            for stress in ("0", "1"):
                env = dict(os.environ, CSXX_WORKERS="1", CSXX_GC_STRESS=stress)
                for n, args in enumerate(([], ["256", "on"], ["255", "off"])):
                    working = root / f"gc-{stress}-{n}"
                    working.mkdir()
                    result = subprocess.run([app, *args], cwd=working, env=env, timeout=120,
                                            stdout=subprocess.PIPE, text=True, check=True)
                    if not args and result.stdout.strip() != "writer OK":
                        raise ValueError(f"Writer {policy} did not complete the native fixture")
            print(f"Policy {policy} writer and checkpoint checks passed ({digest})")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    check(parser.parse_args().compiler)
