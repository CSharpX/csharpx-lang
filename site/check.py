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
from urllib.parse import unquote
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


def check_public_docs(folder, data):
    # This is the Pages push workflow. Only the binaries and measurements
    # come from the public release. Guides, CLI and fixtures come from main.
    version = build.packages.public_version()
    tag = f"v{version}"
    extension = version.split("-")[0]
    names = [f"csharpx-{extension}.vsix", f"csharpx-measurements-{version}.zip", "csharpx.rb", "SHA256SUMS"]
    names += [f"csharpx-sdk-{version}-{host}.zip" for host in build.HOSTS.values()]
    assets = [dict(name=name, size=5, sha256=sha256(b"asset").hexdigest()) for name in names]
    for name in build.packages.INSTALLERS:
        content = (build.ROOT / name).read_bytes()
        assets.append(dict(name=name, size=len(content), sha256=sha256(content).hexdigest()))
    manifest = folder / "public.json"
    manifest.write_text(json.dumps(dict(data, version=version, assets=assets, compatibility=True)))
    files = build.build(public_manifest=manifest)
    home, downloads = files["index.html"], files["download/index.html"]
    notes, docs = files["releases/index.html"], files["docs/index.html"]
    comparison = files["compatibility/index.html"]
    public = f"{build.REPO}/releases/download/{tag}"
    assert f'href="{build.REPO}/releases/tag/{tag}">Public SDK {tag}</a>' in home
    assert f'href="releases/#development">Development {build.TAG}</a>' in home
    assert f"VS Code extension {extension}</a>" in notes
    assert 'href="../download/#vscode"' in notes and 'id="vscode"' in downloads
    assert f"curl -fsSLO {public}/install.sh" in home and f"{public}/install.ps1" in home
    assert {url for url in build.Links(downloads).links if "/releases/download/" in url} == {
        f'{public}/{asset["name"]}' for asset in assets}
    assert f'/blob/main/docs/install.md">Install {tag}</a>' in docs
    assert f"/blob/{tag}/docs/language.md" in docs and "/blob/main/docs/stability.md" in docs
    assert f"/blob/{tag}/docs/install.md" not in docs
    assert f"/blob/{tag}/docs/compatibility.md" in comparison
    assert "expectations on <code>main</code>" in comparison and ">Verified<" not in comparison
    assert 'value="releases"' in docs and 'data-kind="releases"' in docs
    assert "/blob/main/docs/quality-results.md" in docs
    if build.VERSION == "0.42.0-beta.1":
        assert 'href="releases/#rc-4">1.0.0-rc.4 rehearsal</a>' in home
    report = build.read(build.ROOT / "docs/quality-results.md")
    for result in ("1.0.0-rc.4", "2,834", "345", "21 of 25"):
        assert result in notes and result in report
    for run in (52213945357, 52205258719, 52320718785):
        url = f"{build.REPO}/actions/runs/{run}"
        assert url in notes and url in report


# Keep mathematical symbols, accented names and Unicode examples intact.
IDEOGRAPH_RANGES = ((0x3400, 0x4DBF), (0x4E00, 0x9FFF), (0xF900, 0xFAFF),
                    (0x20000, 0x2FA1F), (0x30000, 0x3347F))
OBSOLETE_GUIDE_SUFFIX = ".zh"
GUIDE_PATTERN = re.compile(
    "[" + "".join(f"{chr(lo)}-{chr(hi)}" for lo, hi in IDEOGRAPH_RANGES)
    + "]|" + re.escape(OBSOLETE_GUIDE_SUFFIX) + r"(?:-[a-z]+)?\.md\b", re.I)
UNICODE_ESCAPE = re.compile(r"\\(?:u[0-9a-fA-F]{4}|U[0-9a-fA-F]{8}|u\{[0-9a-fA-F]{1,6}\})")


def invalid_guide_text(value):
    def decode_escape(match):
        point = int(match[0][2:].strip("{}"), 16)
        return chr(point) if point <= 0x10FFFF else match[0]

    decoded = UNICODE_ESCAPE.sub(decode_escape, unescape(unquote(value)))
    return GUIDE_PATTERN.search(decoded)


def check_guide_text(path, text):
    if invalid_guide_text(path):
        raise ValueError(f"{path}: use the canonical English guide filename")
    for line, content in enumerate(text.splitlines(), 1):
        if invalid_guide_text(content):
            raise ValueError(f"{path}:{line}: use English text and the canonical guide filename")


def check_guide_links(guides):
    # Check the simple Markdown links between the GPU guides. The site itself
    # links to repository files, so the HTML link checker cannot follow them.
    anchors = {}
    for name, text in guides.items():
        headings = re.findall(r"^#+ (.+)$", text, re.M)
        anchors[name] = {re.sub(r"[^\w -]", "", h.lower()).replace(" ", "-") for h in headings}
        anchors[name].update(re.findall(r'<a id="([^"]+)">', text))
    for name, text in guides.items():
        prefix = "docs/" if name == "../README.md" else ""
        for target, fragment in re.findall(r"\]\(" + prefix + r"(gpu[\w.-]*\.md)(?:#([^)]*))?\)", text):
            if target not in anchors or (fragment and fragment not in anchors[target]):
                raise ValueError(f"{name}: missing guide or heading {target}#{fragment}")


def fixtures(folder):
    paths = {p.relative_to(build.ROOT).as_posix() for p in build.guide_paths()}
    assert paths == build.DOC_KINDS.keys(), paths ^ build.DOC_KINDS.keys()
    assert set(build.DOC_KINDS.values()) <= build.DOC_LABELS.keys()
    gpu = {path for path in paths if path.startswith("docs/gpu")}
    assert "docs/gpu.md" in gpu
    assert gpu == {path for path, kind in build.DOC_KINDS.items() if kind == "gpu"}
    guides = {}
    for path in sorted(paths | {"README.md", "docs/README.md"}):
        text = build.read(build.ROOT / path)
        check_guide_text(path, text)
        if path in gpu or path in {"docs/README.md", "README.md"}:
            guides["../README.md" if path == "README.md" else Path(path).name] = text
    check_guide_links(guides)
    obsolete = f"sample{OBSOLETE_GUIDE_SUFFIX}.md"
    expect_error(check_guide_text, obsolete, "Example")
    expect_error(check_guide_text, "sample.md", "Example\n" + chr(0x4E00))
    expect_error(check_guide_text, "sample.md", f"[Guide]({obsolete})")
    expect_error(check_guide_text, "sample.md", f"&#{0x20000};")
    for escaped in (rf"\u{0x4E00:04x}", rf"\U{0x20000:08x}", rf"\u{{{0x4E00:x}}}"):
        expect_error(check_guide_text, "sample.md", escaped)
    encoded = "".join(f"%{byte:02X}" for byte in chr(0x4E00).encode())
    expect_error(check_guide_text, "sample.md", f"[Guide]({encoded})")
    expect_error(check_guide_links, {"gpu.md": "[Missing](gpu-missing.md)"})
    expect_error(check_guide_links, {"../README.md": "[Missing](docs/gpu-missing.md)"})
    expect_error(check_guide_links, {"gpu.md": "[Missing](gpu.md#unknown)"})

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
    assert f"Browse all {len(paths)} guides" in draft["index.html"]
    assert draft["docs/index.html"].count('data-kind="gpu"') == len(gpu)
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
    assert f'data-docs="{build.REPO}/blob/{data["commit"]}/"' in first["docs/index.html"]
    assert "/blob/main/docs/install.md" in first["docs/index.html"]
    assert "/blob/main/docs/quality-results.md" not in first["docs/index.html"]
    assert "releases/#development" not in first["index.html"]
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
    assert "VS Code extension " not in fallback_files["releases/index.html"]
    check_public_docs(folder, data)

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
    assert f"CSharpX {build.VERSION}</p>" in measured["index.html"]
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
