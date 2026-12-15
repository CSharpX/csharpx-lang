"""Exercise the static site and its allowlisted first-run examples offline."""

import argparse
from html import unescape
import json
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory

import build


def expect_error(function, *args):
    try:
        function(*args)
    except ValueError:
        return
    raise AssertionError("Invalid website data was accepted")


def fixtures(folder):
    data = dict(version=build.VERSION, commit="a" * 40, run_id=1, published_at="2026-01-01T00:00:00Z")
    names = ["install.ps1", "install.sh", "SHA256SUMS"]
    names += [f"csharpx-sdk-{build.VERSION}-{host}.zip" for host in build.HOSTS.values()]
    data["assets"] = [dict(name=name, size=20, sha256="b" * 64) for name in names]

    draft = build.build()
    assert build.DOWNLOAD not in draft["index.html"] + draft["download/index.html"]
    assert "Not measured" in draft["benchmarks/index.html"]
    assert "Unverified" in draft["compatibility/index.html"]
    manifest = folder / "release.json"
    manifest.write_text(json.dumps(data))
    first = build.build(manifest)
    assert "brew install" not in first["index.html"]
    assert "Unverified" in first["compatibility/index.html"]

    data.update(compatibility=True, homebrew=True)
    manifest.write_text(json.dumps(data))
    files = build.build(manifest)
    assert "brew install" in files["index.html"]
    assert "Verified" in files["compatibility/index.html"]
    assert all(build.DOWNLOAD + "/" + name in files["download/index.html"] for name in names)
    assert build.HELLO in files["index.html"] and build.HELLO in files["start/index.html"]

    data["assets"].append(data["assets"][0])
    manifest.write_text(json.dumps(data))
    expect_error(build.build, manifest)
    data["assets"].pop()
    data["assets"][0]["sha256"] = "wrong"
    manifest.write_text(json.dumps(data))
    expect_error(build.build, manifest)
    for bad in ("/subpath", "../outside", "missing/", "#nonexistent", build.DOWNLOAD + "/extra.zip"):
        expect_error(build.validate, {"index.html": f'<a href="{bad}">bad</a>'}, build.Preview(None))

    # A report from a different commit must never be featured on the home page.
    data["assets"][0]["sha256"] = "b" * 64
    manifest.write_text(json.dumps(data))
    origin = folder / "source.json"
    report = folder / "log-ab-0.19-final.json"
    origin.write_text(json.dumps({"commit": "c" * 40, "platform": "Fixture"}))
    values = dict(elapsed_ms=11, rows_per_second=90909, peak_rss_bytes=2000, allocated_bytes_per_row=12)
    result = dict(rows=1000, rounds=6, input_sha256="d" * 64, medians=dict(original=values, block=values))
    report.write_text(json.dumps(result))
    assert "Not measured" in build.build(manifest, folder)["index.html"]
    origin.write_text(json.dumps({"commit": data["commit"], "platform": "Fixture"}))
    assert "Buffered log parsing" in build.build(manifest, folder)["index.html"]
    result["medians"].update(eager=values, copy=values)
    report.write_text(json.dumps(result))
    measured = build.build(manifest, folder)
    assert "eager split" in measured["index.html"] and "copy each key" in measured["benchmarks/index.html"]
    assert json.loads(measured[f"benchmarks/{report.name}"]) == result
    result["rounds"] = 0
    report.write_text(json.dumps(result))
    expect_error(build.build, manifest, folder)
    print("Verified links, asset gating, CI states and benchmark attribution.")
    return files["index.html"]


def programs(folder, compiler, home):
    def csxx(*args):
        return subprocess.check_output([compiler, *args], text=True, cwd=folder, timeout=90)

    # Never execute arbitrary commands extracted from the website.
    assert build.HELLO == "csxx new HelloWorld\ncsxx run HelloWorld"
    csxx("new", "HelloWorld")
    assert csxx("run", "HelloWorld") == build.OUTPUT + "\n"
    project = folder / "HelloWorld"
    program = project / "Program.csxx"
    assert program.read_text() == build.read(build.ROOT / "examples/Hello/Program.csxx")
    csxx("build", "HelloWorld", "--release")
    exe = project / "bin/Release/HelloWorld"
    if not exe.exists():
        exe = exe.with_suffix(".exe")
    assert subprocess.check_output([exe], cwd=folder, text=True, timeout=10) == build.OUTPUT + "\n"
    for sample in ("linq", "tasks", "pointers"):
        code = re.search(f'<article id="{sample}">.*?<pre><code>(.*?)</code>', home, re.S)[1]
        program.write_text(unescape(re.sub("<[^>]+>", "", code)) + "\n", encoding="utf-8")
        assert csxx("run", "HelloWorld") == "42\n"
        assert csxx("run", "HelloWorld", "--release") == "42\n"
    for name, (_, _, output) in build.SAMPLES.items():
        shutil.copytree(build.ROOT / "examples" / name, folder / name,
                        ignore=shutil.ignore_patterns("bin", "obj"))
        assert csxx("run", name, "--release") == output + "\n"
    print("Verified HelloWorld, the standalone executable, three snippets and four SDK examples.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, help="also compile and run the examples with this csxx")
    args = parser.parse_args()
    with TemporaryDirectory(prefix="CSharpX site ") as directory:
        folder = Path(directory)
        home = fixtures(folder)
        if args.compiler:
            programs(folder, args.compiler.resolve(), home)


if __name__ == "__main__":
    main()
