"""Stage one private StoreApi grouping experiment without modifying the shipping project."""

import argparse
from pathlib import Path


def coalesce(source, warm_delay_ms=2):
    if warm_delay_ms not in (1, 2):
        raise ValueError("Expected one or two milliseconds")
    anchor = "        if (samples < 16 || slow < 12 || now < saturatedUntil) return false;"
    if source.count(anchor) != 1:
        raise ValueError("Unexpected CommitWindow policy")
    # Preserve the existing wait exactly outside a warm, busy, intermediate
    # band. Count all commits in the original window when evaluating it.
    edits = [
        ("    private int slow;", "    private int slow;\n    private int warmHistory;\n    private int warm;"),
        (anchor, """        if (samples < 16 || now < saturatedUntil) return false;
        if (slow < 12)
        {
            if (warm < 12 || now >= busyUntil) return false;
            int available = 1 + commands.Count / 3;
            return available >= 3 && available < 6 && available < capacity;
        }"""),
        ("        if ((history & 0x8000) != 0) slow--;", """        if ((warmHistory & 0x8000) != 0) warm--;
        warmHistory = (warmHistory << 1) & 0xffff;
        if (end - start >= 2 * Stopwatch.Frequency / 1000)
        {
            warmHistory |= 1;
            warm++;
        }
        if ((history & 0x8000) != 0) slow--;"""),
    ]
    if warm_delay_ms == 1:
        marker = "    internal void Waited(long elapsed, bool accepted)"
        edits.extend([
            (marker, "    internal int DelayMilliseconds() => slow < 12 ? 1 : 2;\n\n" + marker),
            ("await Task.Delay(2);", "await Task.Delay(window.DelayMilliseconds());"),
        ])
    for old, new in edits:
        if source.count(old) != 1:
            raise ValueError("Unexpected CommitWindow layout")
        source = source.replace(old, new)
    return source


def stage(destination, warm_delay_ms=2):
    examples = Path(__file__).resolve().parents[3] / "examples"
    notes = examples / "StoreApi/Notes.csxx"
    updated = coalesce(notes.read_text(encoding="utf-8"), warm_delay_ms)
    destination.mkdir(parents=True, exist_ok=False)
    for name in ("StoreApi", "CSharpX.Routing"):
        output = destination / "examples" / name
        output.mkdir(parents=True)
        for path in (examples / name).iterdir():
            if path.suffix in (".csxx", ".csxxproj"):
                (output / path.name).write_bytes(updated.encode() if path == notes else path.read_bytes())
    return destination / "examples/StoreApi"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--warm-delay-ms", type=int, choices=(1, 2), default=2)
    args = parser.parse_args()
    print(stage(args.destination, args.warm_delay_ms))
