"""Exercise the static site and its allowlisted first-run examples offline."""

import argparse
from hashlib import sha256
from html import unescape
import json
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory
from zipfile import ZipFile

import build
import metrics
from site_release import extract_reports


def expect_error(function, *args):
    try:
        function(*args)
    except ValueError:
        return
    raise AssertionError("Invalid website data was accepted")


def check_bundle(folder):
    # Exercise the downloader's local verification without contacting GitHub.
    archive = folder / "fixture.zip"
    reports = folder / "extracted"
    version, commit = build.VERSION, "a" * 40
    series = ".".join(version.split(".")[:2])
    names = [f"{slug}-{series}-final.json" for slug, _, _ in metrics.REPORTS]

    def bundle(sdk=version, files=names, **metadata):
        with ZipFile(archive, "w") as output:
            output.writestr("source.json", json.dumps(dict(commit=commit, version=sdk, **metadata)))
            for name in files:
                output.writestr(name, "{}")
        return sha256(archive.read_bytes()).hexdigest()

    def reject(reason, digest, sha=commit):
        try:
            extract_reports(archive, reports, digest, sha, version)
        except SystemExit as error:
            assert reason in str(error) and not reports.exists()
        else:
            raise AssertionError(f"Invalid benchmark {reason} was accepted")

    digest = bundle()
    reject("digest", "0" * 64)
    reject("commit", digest, "b" * 40)
    reject("version", bundle("0.0.0-stale"))
    reject(names[-1], bundle(files=names[:-1]))
    checksums = {name: sha256(b"{}").hexdigest() for name in names}
    reject("report hashes", bundle(reports_sha256={}))
    reject("report hashes", bundle(reports_sha256={**checksums, names[0]: "0" * 64}))
    extract_reports(archive, folder / "legacy", bundle(), commit, version)
    extract_reports(archive, reports, bundle(reports_sha256=checksums), commit, version)
    assert {f.name for f in reports.iterdir()} == {"source.json", *names}


def fixtures(folder):
    data = dict(version=build.VERSION, commit="a" * 40, run_id=1, published_at="2026-01-01T00:00:00Z")
    installers = build.packages.candidate_installers()
    names = [*installers, "SHA256SUMS"]
    names += [f"csharpx-sdk-{build.VERSION}-{host}.zip" for host in build.HOSTS.values()]
    data["assets"] = []
    for name in names:
        content = installers.get(name, b"fixture")
        data["assets"].append(dict(name=name, size=len(content), sha256=sha256(content).hexdigest()))

    draft = build.build()
    assert draft["CNAME"] == "csharpx.org\n"
    assert "/releases/download/" not in draft["index.html"] + draft["download/index.html"]
    assert "Development" in draft["releases/index.html"]
    assert "brew install" not in draft["download/index.html"]
    assert "winget install" not in draft["download/index.html"]
    assert "SHA256SUMS.sig" not in draft["download/index.html"]
    assert f"Browse all {len(build.guide_paths())} guides" in draft["index.html"]
    assert "release-rehearsal.md" in draft["releases/index.html"]
    assert '<article id="InventoryApi">' in draft["examples/index.html"]
    assert "InventoryClient --release -- 8091 7 3" in draft["examples/index.html"]
    assert 'CSXX_GC_PROFILE_MODE=summary' in draft["releases/index.html"]
    assert 'CSXX_GC_PROCESS_REUSE_BYTES' in draft["releases/index.html"]
    assert 'sqlite-writer-reuse-in-026' in draft["releases/index.html"]
    assert 'backend-stability.md' in draft["releases/index.html"]
    assert '<article id="CapacityApi">' in draft["examples/index.html"]
    assert '<article id="RewardPoints">' in draft["examples/index.html"]
    assert '<article id="BatchTotals">' in draft["examples/index.html"]
    assert '<article id="ParcelDesk">' in draft["examples/index.html"]
    assert '<article id="InvoiceJournal">' in draft["examples/index.html"]
    assert 'href="../examples/#InvoiceJournal"' in draft["releases/index.html"]
    assert "Positional record classes and structs" in draft["compatibility/index.html"]
    for feature in ("CSXX_BUILD_TRACE", "--no-cache", "incremental-builds.md", "RewardPoints", "OverflowException", "MaxBufferedBytes", "ListenBacklog", "CapacityApi", "Memory&lt;byte&gt;", "MemoryPool&lt;byte&gt;.Shared", "LeasedCopy", "ReadOnlySpan&lt;byte&gt;", "Span&lt;byte&gt;", "stackalloc", "csxx emit-header", "csxx abi"):
        assert feature in draft["releases/index.html"]
    assert "Not measured" in draft["benchmarks/index.html"]
    assert "Unverified" in draft["compatibility/index.html"]
    manifest = folder / "release.json"
    manifest.write_text(json.dumps(data))
    first = build.build(manifest)
    assert "brew install" not in first["index.html"]
    assert "brew install" not in first["download/index.html"]
    assert "SHA256SUMS.sig" not in first["download/index.html"]
    assert "Unverified" in first["compatibility/index.html"]
    assert f"curl -fsSLO {build.DOWNLOAD}/install.sh" in first["index.html"]
    assert f"Invoke-WebRequest -UseBasicParsing {build.DOWNLOAD}/install.ps1" in first["index.html"]
    assert f'/blob/{data["commit"]}/install.' not in first["index.html"]
    assert "/releases/download/" not in first["index.html"].replace(build.DOWNLOAD, "")

    # A published fallback must never label the current checkout a public release.
    published = build.packages.public_version()
    fallback = folder / "fallback.json"
    fallback.write_text(json.dumps(dict(data, version=published, assets=[])))
    fallback_files = build.build(public_manifest=fallback)
    assert f"<strong>{build.TAG}</strong><span>Development</span>" in fallback_files["releases/index.html"]
    assert f"SDK v{published}" in fallback_files["index.html"]
    assert 'href="https://github.com/CSharpX/csharpx-lang/releases/download/' not in fallback_files["index.html"]

    signature = dict(name="SHA256SUMS.sig", size=256, sha256="f" * 64)
    manifest.write_text(json.dumps(dict(data, assets=[*data["assets"], signature])))
    page = build.build(manifest)["download/index.html"]
    assert build.DOWNLOAD + "/SHA256SUMS.sig" in page and "independently trusted" in page

    manifest.write_text(json.dumps({**data, "version": "0.0.0-stale"}))
    expect_error(build.build, manifest)
    for script in data["assets"][:len(installers)]:
        for key, bad in (("sha256", "0" * 64), ("size", script["size"] + 1)):
            previous = script[key]
            script[key] = bad
            manifest.write_text(json.dumps(data))
            expect_error(build.build, manifest)
            script[key] = previous
    missing = [a for a in data["assets"] if a["name"] != "SHA256SUMS"]
    manifest.write_text(json.dumps({**data, "assets": missing}))
    assert "/releases/download/" not in build.build(manifest)["index.html"]

    data.update(compatibility=True, homebrew=True)
    manifest.write_text(json.dumps(data))
    files = build.build(manifest)
    assert "brew install" in files["index.html"]
    assert "brew install" in files["download/index.html"]
    assert "Verified" in files["compatibility/index.html"]
    cases = json.loads((build.ROOT / "tests/compatibility/cases.json").read_bytes())
    assert f"{sum(map(len, cases.values()))} cases" in files["compatibility/index.html"]
    assert f"{sum(map(len, cases.values()))}-case" in files["index.html"]
    assert 'id="OrdersApi"' in files["examples/index.html"]
    assert "/blob/main/docs/install.md" in files["download/index.html"]
    assert all(build.DOWNLOAD + "/" + name in files["download/index.html"] for name in names)
    assert build.HELLO in files["index.html"] and build.HELLO in files["start/index.html"]

    data["assets"].append(data["assets"][0])
    manifest.write_text(json.dumps(data))
    expect_error(build.build, manifest)
    data["assets"].pop()
    data["assets"][-1]["sha256"] = "wrong"
    manifest.write_text(json.dumps(data))
    expect_error(build.build, manifest)
    for bad in ("/subpath", "../outside", "missing/", "#nonexistent", build.DOWNLOAD + "/extra.zip"):
        expect_error(build.validate, {"index.html": f'<a href="{bad}">bad</a>'}, build.Preview(None))

    # A report from a different commit or SDK cannot be featured on the home page.
    check_bundle(folder)
    data["assets"][-1]["sha256"] = "b" * 64
    manifest.write_text(json.dumps(data))
    origin = folder / "source.json"
    report = folder / "log-ab-0.19-final.json"
    origin.write_text(json.dumps({"commit": data["commit"], "platform": "Fixture"}))
    values = dict(elapsed_ms=11, rows_per_second=90909, peak_rss_bytes=2000, allocated_bytes_per_row=12)
    result = dict(rows=1000, rounds=6, input_sha256="d" * 64, medians=dict(original=values, block=values))
    report.write_text(json.dumps(result))
    historical = build.build(manifest, folder)
    assert "Not measured" in historical["index.html"]
    assert "CSharpX 0.19" in historical["benchmarks/index.html"]
    assert f"benchmarks/{report.name}" in historical
    origin.write_text(json.dumps(dict(commit=data["commit"], version="0.19.0-alpha.1")))
    historical = build.build(manifest, folder)
    assert "Not measured" in historical["index.html"]
    assert "CSharpX 0.19.0-alpha.1" in historical["benchmarks/index.html"]
    origin.write_text(json.dumps(dict(commit=data["commit"], version="../invalid")))
    expect_error(build.build, manifest, folder)
    report = folder / metrics.report_name("log-ab", build.VERSION)
    report.write_text(json.dumps(result))
    origin.write_text(json.dumps(dict(commit="c" * 40, version=build.VERSION)))
    assert "Not measured" in build.build(manifest, folder)["index.html"]
    origin.write_text(json.dumps(dict(commit=data["commit"], version=build.VERSION)))
    assert "Buffered log parsing" in build.build(manifest, folder)["index.html"]
    result["medians"].update(eager=values, copy=values)
    report.write_text(json.dumps(result))
    measured = build.build(manifest, folder)
    assert "eager split" in measured["index.html"] and "copy each key" in measured["benchmarks/index.html"]
    assert f"--output {report.name}" in measured["benchmarks/index.html"]
    assert "log-ab-0.19-final.json" not in measured["benchmarks/index.html"]
    assert json.loads(measured[f"benchmarks/{report.name}"]) == result
    report.write_text(json.dumps({**result, "builds": {"block": {"compiler": "csxx 0.0.0-stale"}}}))
    expect_error(build.build, manifest, folder)
    result["rounds"] = 0
    report.write_text(json.dumps(result))
    expect_error(build.build, manifest, folder)
    print("Verified links, asset gating, CI states and benchmark attribution.")
    return files["index.html"]


def programs(folder, compiler, home):
    def csxx(*args):
        return subprocess.check_output([compiler, *args], text=True, cwd=folder, timeout=90)

    # Never execute arbitrary commands extracted from the website.
    assert build.HELLO == "csxx new console -o HelloWorld\ncsxx run HelloWorld"
    csxx("new", "console", "-o", "HelloWorld")
    assert csxx("run", "HelloWorld") == build.OUTPUT + "\n"
    project = folder / "HelloWorld"
    program = project / "Program.csxx"
    assert program.read_text() == build.read(build.ROOT / "examples/Hello/Program.csxx")
    csxx("build", "HelloWorld", "--release")
    exe = project / "bin/Release/HelloWorld"
    if not exe.exists():
        exe = exe.with_suffix(".exe")
    assert subprocess.check_output([exe], cwd=folder, text=True, timeout=10) == build.OUTPUT + "\n"
    for sample in ("linq", "records", "spans", "tasks", "pointers"):
        code = re.search(f'<article id="{sample}">.*?<pre><code>(.*?)</code>', home, re.S)[1]
        program.write_text(unescape(re.sub("<[^>]+>", "", code)) + "\n", encoding="utf-8")
        assert csxx("run", "HelloWorld") == "42\n"
        assert csxx("run", "HelloWorld", "--release") == "42\n"
    for name, (_, _, output) in build.SAMPLES.items():
        shutil.copytree(build.ROOT / "examples" / name, folder / name,
                        ignore=shutil.ignore_patterns("bin", "obj"))
        assert csxx("run", name, "--release") == output + "\n"
    print(f"Verified HelloWorld, the standalone executable, five snippets and {len(build.SAMPLES)} SDK examples.")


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
