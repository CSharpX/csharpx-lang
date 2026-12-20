"""Build a private StoreApi tree with a different admission rule for grouped commits."""

import argparse
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def variant(source, rate_window=False):
    if rate_window:
        policy, delay = "RateWindow", 6
        conflict = "Cannot combine admission experiments."
        first = later = "if (id != null) window.Conditional();"
        committed = """if (failed || !changed) window.Reset();
                        else window.Committed(start, Stopwatch.GetTimestamp(), count);"""
        edits = [
            ("bool changed = results[0] > 0;",
             """bool changed = results[0] > 0;
                        bool failed = false;"""),
            ("if (results[count - 1] > 0) changed = true;",
             """if (results[count - 1] > 0) changed = true;
                            if (results[count - 1] == -2) failed = true;"""),
        ]
    else:
        policy, delay = "AppendWindow", 1
        conflict = "This test replaces the steady timer."
        first = """bool appending = id == null;
                if (!appending) window.Reset();"""
        later = "if (id != null) appending = false;"
        committed = """if (appending) window.Committed(start, Stopwatch.GetTimestamp(), count, changed);
                        else window.Reset();"""
        edits = []
    edits.extend([
        ("var window = new CommitWindow(steadyWait);",
         f"""if (steadyWait || burstWait || drainReady) throw new ArgumentException("{conflict}");
            var window = new {policy}();"""),
        ("bool cooling = burstWait && window.Cooling(now);", "bool cooling = false;"),
        ("long now = Stopwatch.GetTimestamp();",
         f"""{first}
                long now = Stopwatch.GetTimestamp();"""),
        ("await Task.Delay(2);", f"await Task.Delay({delay});"),
        ("commands.TryRead(out id);",
         f"""commands.TryRead(out id);
                            {later}"""),
        ("window.Committed(start, Stopwatch.GetTimestamp(), count, changed);", committed),
        ('db.Execute("ROLLBACK");', 'db.Execute("ROLLBACK");\n                        window.Reset();'),
        ('db.Close();\n                    committed = false;',
         'db.Close();\n                    committed = false;\n                    window.Reset();'),
    ])
    for before, after in edits:
        if source.count(before) != 1:
            raise ValueError(f"Unexpected StoreApi writer around {before!r}")
        source = source.replace(before, after)
    return source + "\n" + (HERE / f"{policy}.csxx").read_text(encoding="utf-8")


def stage(destination, rate_window=False):
    examples = ROOT / "examples"
    notes = examples / "StoreApi/Notes.csxx"
    data = variant(notes.read_text(encoding="utf-8"), rate_window)
    destination.mkdir(parents=True, exist_ok=False)
    for name in ("StoreApi", "CSharpX.Routing"):
        path = destination / "examples" / name
        path.mkdir(parents=True)
        for f in (examples / name).iterdir():
            if f.suffix in (".csxx", ".csxxproj"):
                (path / f.name).write_bytes(data.encode() if f == notes else f.read_bytes())
    return destination / "examples/StoreApi"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--rate-window", action="store_true", help="Use the rate-sensitive policy C instead of B")
    args = parser.parse_args()
    print(stage(args.destination, args.rate_window))
