"""Build a private StoreApi tree with a different admission rule for grouped commits."""

import argparse
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def variant(source):
    edits = [
        ("var window = new CommitWindow(steadyWait);",
         """if (steadyWait) throw new ArgumentException("This test replaces the steady timer.");
            var window = new AppendWindow();"""),
        ("long now = Stopwatch.GetTimestamp();",
         """bool appending = id == null;
                if (!appending) window.Reset();
                long now = Stopwatch.GetTimestamp();"""),
        ("await Task.Delay(2);", "await Task.Delay(1);"),
        ("commands.TryRead(out id);",
         """commands.TryRead(out id);
                            if (id != null) appending = false;"""),
        ("window.Committed(start, Stopwatch.GetTimestamp(), count, changed);",
         """if (appending) window.Committed(start, Stopwatch.GetTimestamp(), count, changed);
                        else window.Reset();"""),
        ('db.Execute("ROLLBACK");', 'db.Execute("ROLLBACK");\n                        window.Reset();'),
        ('db.Close();\n                    for (int i = 0; i < count; i++)',
         'db.Close();\n                    window.Reset();\n                    for (int i = 0; i < count; i++)'),
    ]
    for before, after in edits:
        if source.count(before) != 1:
            raise ValueError(f"Unexpected StoreApi writer around {before!r}")
        source = source.replace(before, after)
    return source + "\n" + (HERE / "AppendWindow.csxx").read_text(encoding="utf-8")


def stage(destination):
    examples = ROOT / "examples"
    notes = examples / "StoreApi/Notes.csxx"
    data = variant(notes.read_text(encoding="utf-8"))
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
    print(stage(parser.parse_args().destination))
