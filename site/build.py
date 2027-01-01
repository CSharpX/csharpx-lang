"""Build the CSharpX Pages site from an SDK checkout. Standard library only."""

import argparse
from datetime import datetime
from hashlib import sha256
from html import escape as h
from html.parser import HTMLParser
import json
from pathlib import Path
import posixpath
import re
from string import Template
import sys
from urllib.parse import urlsplit

from metrics import benchmarks

SITE = Path(__file__).resolve().parent
ROOT = SITE.parent
sys.path.insert(0, str(ROOT / "tools"))
import package_managers as packages

REPO = packages.REPOSITORY
README = (ROOT / "README.md").read_text(encoding="utf-8")
VERSION = packages.version()
TAG = f"v{VERSION}"
RELEASE = f"{REPO}/releases/tag/{TAG}"
DOWNLOAD = f"{REPO}/releases/download/{TAG}"
HOSTS = {
    "macOS · Apple Silicon": "aarch64-apple-darwin",
    "macOS · Intel": "x86_64-apple-darwin",
    "Ubuntu 24.04 · x64": "x86_64-unknown-linux-gnu",
    "Windows · x64": "x86_64-pc-windows-msvc",
}
NAV = {
    "download": "Download",
    "start": "Get Started",
    "docs": "Docs",
    "examples": "Examples",
    "compatibility": "Compatibility",
    "benchmarks": "Benchmarks",
    "releases": "Releases",
}

DOC_LABELS = {
    "getting-started": "Getting started & CLI",
    "language": "Language & compatibility",
    "spans-abi": "Spans, memory & C ABI",
    "gpu": "GPU & TorchSharp (experimental)",
    "concurrency": "Tasks & async I/O",
    "services-db": "HTTP, TLS & databases",
    "verification": "Formal verification",
    "compiler-gc": "Compiler & GC internals",
    "benchmarks-ops": "Benchmarks & operations",
    "releases": "Releases & migration",
}

DOC_KINDS = {
    "docs/install.md": "getting-started",
    "docs/first-run.md": "getting-started",
    "docs/packages.md": "getting-started",
    "docs/incremental-builds.md": "getting-started",
    "docs/CONTRIBUTING.md": "getting-started",
    "editors/vscode/README.md": "getting-started",
    "docs/language.md": "language",
    "docs/compatibility.md": "language",
    "docs/enums.md": "language",
    "docs/generic-inference.md": "language",
    "docs/functions.md": "language",
    "docs/json.md": "language",
    "docs/runtime-faults.md": "language",
    "docs/byte-views.md": "spans-abi",
    "docs/utf8-parsing.md": "spans-abi",
    "docs/byte-memory.md": "spans-abi",
    "docs/stream-memory.md": "spans-abi",
    "docs/byte.md": "spans-abi",
    "docs/numerics.md": "spans-abi",
    "docs/memory.md": "spans-abi",
    "docs/native-abi.md": "spans-abi",
    "docs/gpu.md": "gpu",
    "docs/gpu-api.md": "gpu",
    "docs/gpu-ascend-unsupported.md": "gpu",
    "docs/gpu-broadcast-validation.md": "gpu",
    "docs/gpu-compiler.md": "gpu",
    "docs/gpu-compiler-next.md": "gpu",
    "docs/gpu-compiler-tasks.md": "gpu",
    "docs/gpu-cuda-routes.md": "gpu",
    "docs/gpu-references.md": "gpu",
    "docs/gpu-tile-dispatch.md": "gpu",
    "docs/gpu-tile-rs.md": "gpu",
    "docs/tasks.md": "concurrency",
    "docs/task-composition.md": "concurrency",
    "docs/channels.md": "concurrency",
    "docs/concurrent-queue.md": "concurrency",
    "docs/bounded-queue.md": "concurrency",
    "docs/streams.md": "concurrency",
    "docs/file-async.md": "concurrency",
    "docs/async-disposal.md": "concurrency",
    "docs/http-async.md": "concurrency",
    "docs/http-server.md": "services-db",
    "docs/routing.md": "services-db",
    "docs/middleware.md": "services-db",
    "docs/service-operations.md": "services-db",
    "docs/sqlite.md": "services-db",
    "docs/postgres.md": "services-db",
    "docs/proofs.md": "verification",
    "docs/closed-programs.md": "verification",
    "docs/design.md": "compiler-gc",
    "docs/bounds-checks.md": "compiler-gc",
    "docs/codegen32.md": "compiler-gc",
    "docs/codegen33.md": "compiler-gc",
    "docs/gc-profile.md": "compiler-gc",
    "docs/gc-pause.md": "compiler-gc",
    "docs/first-use-trials.md": "releases",
    "docs/quality-results.md": "releases",
    "docs/release-rehearsal.md": "releases",
    "docs/roadmap.md": "releases",
    "docs/stability.md": "releases",
    "docs/systems-roadmap.md": "compiler-gc",
    "docs/backend-stability.md": "benchmarks-ops",
    "docs/latency.md": "benchmarks-ops",
    "docs/listener-capacity.md": "benchmarks-ops",
    "docs/listener-profile.md": "benchmarks-ops",
    "docs/log-performance.md": "benchmarks-ops",
    "docs/performance.md": "benchmarks-ops",
    "docs/soak.md": "benchmarks-ops",
    "docs/windows-store-0291.md": "benchmarks-ops",
    "docs/windows-store-030.md": "benchmarks-ops",
}


def read(path):
    return path.read_text(encoding="utf-8")


def template(name, **values):
    return Template(read(SITE / name)).substitute(values)


def link(url, label):
    return f'<a href="{h(url)}">{h(label)}</a>'


def code(text):
    return f"<pre><code>{h(text)}</code></pre>"


def snippet(first):
    matches = [block for block in re.findall(r"^```\w+\n(.*?)\n```", README, re.M | re.S)
               if block.startswith(first)]
    if len(matches) != 1:
        raise ValueError(f"Expected one README code block starting with {first!r}")
    return matches[0]


HELLO = snippet("csxx new console -o HelloWorld")
OUTPUT = snippet("Hello, World!")
SOURCE = snippet("git clone https://github.com/CSharpX/")


class Preview:
    """A trusted, published manifest from the workflow. No live network lookups."""

    def __init__(self, manifest, public_manifest=None):
        self.assets = {}
        self.commit = "main"
        self.benchmark_commit = "main"
        self.sdk_version = VERSION
        self.release_tag = TAG
        self.release_url = RELEASE
        self.download_url = DOWNLOAD
        self.public_fallback = False
        self.compatibility = self.homebrew = False
        self.published = bool(manifest or public_manifest)
        if not self.published:
            return
        if manifest:
            data = json.loads(read(manifest))
            if data["version"] != VERSION or not re.fullmatch("[a-f0-9]{40}", data["commit"]):
                raise ValueError("Manifest must identify the checked-out SDK version and a commit")
            if type(data["run_id"]) is not int or data["run_id"] < 1:
                raise ValueError("Invalid CI run ID")
            self.date = datetime.fromisoformat(data["published_at"].replace("Z", "+00:00")).date()
            self.run = f'{REPO}/actions/runs/{data["run_id"]}'
            self.commit = data["commit"]
            self.benchmark_commit = data["commit"]
            self.compatibility = data.get("compatibility") is True
            self.homebrew = data.get("homebrew") is True
            installers = packages.candidate_installers()
        else:
            data = json.loads(read(public_manifest))
            pub = packages.public_version()
            if data["version"] != pub or not re.fullmatch("[a-f0-9]{40}", data["commit"]):
                raise ValueError("Public manifest must match the pinned public SDK version and a commit")
            self.public_fallback = True
            self.sdk_version = pub
            self.release_tag = f"v{pub}"
            self.release_url = f"{REPO}/releases/tag/v{pub}"
            self.download_url = f"{REPO}/releases/download/v{pub}"
            self.date = datetime.fromisoformat(data["published_at"].replace("Z", "+00:00")).date()
            self.benchmark_commit = data["commit"]
            self.homebrew = data.get("homebrew") is True
            installers = {name: (ROOT / name).read_bytes() for name in packages.INSTALLERS}
        for asset in data["assets"]:
            name = asset["name"]
            if (not re.fullmatch("[a-zA-Z0-9][a-zA-Z0-9._-]*", name) or name in self.assets
                    or type(asset["size"]) is not int or asset["size"] <= 0
                    or not re.fullmatch("[0-9a-fA-F]{64}", asset["sha256"])):
                raise ValueError(f"Invalid or duplicate release asset {name!r}")
            if name in installers:
                script = installers[name]
                if len(script) != asset["size"] or sha256(script).hexdigest() != asset["sha256"].lower():
                    raise ValueError(f"Published {name} differs from the tested installer")
            self.assets[name] = asset

    @property
    def source(self):
        return f"{REPO}/blob/{self.commit}"

    @property
    def extension(self):
        if self.public_fallback:
            return self.sdk_version.split("-")[0]
        return json.loads(read(ROOT / "editors/vscode/package.json"))["version"]

    def versions(self, base):
        links = []
        if self.published:
            links.append(link(self.release_url, f"Public SDK {self.release_tag}"))
        if not self.published or self.public_fallback:
            links.append(link(base + "releases/#development", f"Development {TAG}"))
            if VERSION == "0.42.0-beta.1":
                links.append(link(base + "releases/#rc-4", "1.0.0-rc.4 rehearsal"))
        return '<div class="version">' + "".join(links) + '</div>'

    def has(self, os):
        return any(f"csharpx-sdk-{self.sdk_version}-{host}.zip" in self.assets
                   for label, host in HOSTS.items() if label.startswith(os))

    def provenance(self):
        if not self.published:
            return "Development snapshot · No verified release manifest supplied."
        if self.public_fallback:
            return (f'Downloads and benchmarks use {link(self.release_url, self.release_tag)} '
                    f'({self.date}). Docs track <code>main</code>.')
        return (f'{link(self.release_url, self.release_tag)} · Published {self.date} · '
                f'{link(REPO + "/commit/" + self.commit, self.commit[:10])} · '
                f'{link(self.run, "Build and CI")}')


def installation(preview):
    if not preview.published:
        return "", (f'<p>Prebuilt archives are not attached to this development build. '
                    f'{link("./contribute/", "Compile from source")} with Rust and Clang, or view '
                    f'{link(REPO + "/releases", "tagged releases on GitHub")}.</p>')
    public = f"{REPO}/releases/download/v{packages.public_version()}"
    buttons, panels = [], []
    for name, label, os in (("macos", "macOS", "macOS"), ("linux", "Linux", "Ubuntu"),
                            ("windows", "Windows", "Windows")):
        buttons.append(f'<button type="button" aria-controls="{name}">{label}</button>')
        recipe = ""
        script = "install.ps1" if name == "windows" else "install.sh"
        if not preview.has(os):
            recipe = "<p>No SDK is available for this platform.</p>"
        elif name == "macos" and preview.homebrew:
            recipe = code(snippet("brew install csharpx/")) + "<p>Requires Xcode Command Line Tools.</p>"
        elif {script, "SHA256SUMS"} <= preview.assets.keys():
            if name == "windows":
                command = snippet("Invoke-WebRequest")
                hint = "Run in PowerShell on Windows x64. Adds a local LLVM-MinGW toolchain."
            else:
                command = snippet("curl -fsSLO ")
                hint = "On Ubuntu 24.04 x64, --with-tools installs Clang and native headers with sudo."
                if name == "macos":
                    command = command.replace(" --with-tools", "")
                    hint = "Install Xcode Command Line Tools first."
            if command.count(f"{public}/{script}") != 1:
                raise ValueError(f"Stale README download for {script}")
            # The source tree still targets the previous public release.
            # Use the script whose digest was checked against this manifest.
            command = command.replace(public, preview.download_url)
            recipe = code(command) + f'<p>{hint} Run in an empty folder. {link(preview.download_url + "/" + script, "Inspect script")}</p>'
        else:
            recipe = '<p>Download the matching archive on the <a href="./download/">downloads page</a>.</p>'
        panels.append(f'<article id="{name}"><h4>{label}</h4>{recipe}</article>')
    return ('<div class="switch" role="group" aria-label="Choose a platform" hidden>'
            + "".join(buttons) + "</div>", "".join(panels))


def home(preview, summary):
    platforms, install = installation(preview)
    cases = json.loads(read(ROOT / "tests/compatibility/cases.json"))
    return template("index.html", version=preview.versions(""), source=preview.source, platforms=platforms,
                    guide_count=len(guide_paths()), cases=sum(map(len, cases.values())),
                    install=install, quickstart=code(HELLO), greeting=h(OUTPUT), performance=summary)


def downloads(preview):
    assets = preview.assets
    cards = []
    sdk_ver = preview.sdk_version
    names = {label: f"csharpx-sdk-{sdk_ver}-{host}.zip" for label, host in HOSTS.items()}
    py_ver = packages.pep440_version(sdk_ver)
    names.update({"VS Code extension": f"csharpx-{preview.extension}.vsix",
                  "Routing library": f"CSharpX.Routing.{sdk_ver}.csxxpkg",
                  "WinGet manifests": f"csharpx-winget-{sdk_ver}.zip",
                  "Homebrew formula": "csharpx.rb",
                  "Benchmark reports": f"csharpx-measurements-{sdk_ver}.zip",
                  "Python wheel · macOS ARM64": packages.wheel_name("mac_arm", sdk_ver),
                  "Python wheel · macOS Intel": packages.wheel_name("mac_intel", sdk_ver),
                  "Python wheel · Linux x64": packages.wheel_name("linux", sdk_ver),
                  "Python wheel · Windows x64": packages.wheel_name("windows", sdk_ver),
                  "Python source package": f"csharpx-{py_ver}.tar.gz",
                  "Unix installer": "install.sh", "PowerShell installer": "install.ps1",
                  "Checksum list": "SHA256SUMS"})
    signature = ""
    if {"SHA256SUMS", "SHA256SUMS.sig"} <= assets.keys():
        names["Detached manifest signature"] = "SHA256SUMS.sig"
        signature = (f'<p>Use an independently trusted publisher key to '
                     f'{link(preview.source + "/docs/release-rehearsal.md#staging-and-authentication", "verify the signature")} '
                     'on the checksum list before checking the archive.</p>')
    managers = []
    if preview.homebrew:
        managers.append('<p><strong>Homebrew (macOS and Linux x64)</strong> <code>brew install csharpx/tap/csharpx</code></p>')
    if any(packages.wheel_name(key, sdk_ver) in assets for key in packages.TARGETS):
        managers.append('<p><strong>Python</strong> Install the matching platform wheel with '
                        '<code>pip install &lt;wheel-url&gt;</code> or '
                        '<code>uv tool install --from &lt;wheel-url&gt; csharpx</code>.</p>')
    if f"csharpx-winget-{sdk_ver}.zip" in assets:
        managers.append(f'<p><strong>WinGet (Windows x64)</strong> Extract <code>csharpx-winget-{h(sdk_ver)}.zip</code> and run '
                        '<code>winget install --manifest .\\csharpx-manifest --dependency-source winget</code>.</p>')
    for label, name in names.items():
        if name in assets:
            item = assets[name]
            details = (f'<p>{link(preview.download_url + "/" + name, name)}</p>'
                       f'<p>{item["size"]:,} bytes</p><details><summary>SHA-256</summary>'
                       f'<code>{item["sha256"]}</code></details>')
        elif label in HOSTS:
            details = "<p>No verified archive in this snapshot.</p>"
        else:
            continue
        anchor = ' id="vscode"' if label == "VS Code extension" else ""
        cards.append(f'<article{anchor}><h3>{h(label)}</h3>{details}</article>')
    return f"""<p class="provenance">{preview.provenance()}</p>
        <p>For automated setup, use the <a href="../#install">platform selector</a>.
        Manual ZIP archives require Clang 15+, system headers, and a host linker. Extract the archive,
        add its <code>bin</code> folder to <code>PATH</code>, and continue with <a href="../start/">Get Started</a>.</p>
        <section class="cards">{"".join(cards)}</section>
        {"<h2>Package managers</h2>" if managers else ""}{"".join(managers)}
        <h2>Host requirements</h2>
        <p>macOS uses the Xcode Command Line Tools. On Ubuntu 24.04, install <code>clang build-essential</code>,
        along with <code>libcurl4-openssl-dev</code> for HTTP clients and <code>libsqlite3-dev</code> for SQLite.
        On Windows x64, use LLVM and Visual Studio C++ Build Tools with the Windows SDK in Developer PowerShell,
        or run the PowerShell installer with <code>-WithLLVM</code>.</p>
        <h2>Verify checksums</h2>
        <p>Check your downloaded archive against <code>SHA256SUMS</code> with <code>shasum -a 256</code> on macOS,
        <code>sha256sum</code> on Linux, or <code>Get-FileHash</code> on Windows. A checksum alone cannot identify the publisher.</p>
        {signature}
        <p class="downloads">{link(REPO + "/blob/main/docs/install.md", "Offline setup and removal")}
        {link("../contribute/", "Build from source")}
        {link("../releases/", "Upgrade and rollback")}</p>"""


def start(preview):
    return f"""<div class="example-grid">
        <article>
            <span class="example-meta">01</span>
            <h2>Verify the toolchain</h2>
            <p><a href="../download/">Install the SDK</a> and open a terminal in a writable directory outside the SDK folder.
            <code>csxx doctor</code> compiles and links a small native test binary. Formatting with <code>csxx fmt</code> also uses <code>clang-format</code>.</p>
            {code('csxx doctor')}
        </article>
        <article>
            <span class="example-meta">02</span>
            <h2>Create and run</h2>
            {code(HELLO)}
            <p>The program prints <samp>{h(OUTPUT)}</samp>. Open <code>HelloWorld/Program.csxx</code> to edit the entry point:</p>
            {code(read(ROOT / 'examples/Hello/Program.csxx').strip())}
        </article>
        <article>
            <span class="example-meta">03</span>
            <h2>Compile native or cross-target binaries</h2>
            {code('csxx check HelloWorld' + chr(10) + 'csxx build HelloWorld --release --print-path')}
            <p>From the parent directory, run <code>./HelloWorld/bin/Release/HelloWorld</code> on Unix or
            <code>.\\HelloWorld\\bin\\Release\\HelloWorld.exe</code> on Windows.
            To run it elsewhere, use the {link(preview.source + "/docs/first-run.md#launch-outside-the-project", "path printed by the compiler")}.
            The executable links system libraries directly and runs without the SDK or Clang installed.
            Pass <code>--target &lt;triple&gt;</code> (such as <code>wasm32-unknown-unknown</code> or <code>aarch64-unknown-linux-gnu</code>) to cross-compile.</p>
        </article>
        <article>
            <span class="example-meta">04</span>
            <h2>Type-check and prove</h2>
            <p>Change the greeting to <code>int number = "hello";</code> and run <code>csxx check HelloWorld</code>.
            Type checking runs without invoking Clang and reports the file, line, and diagnostic code.
            With Z3 on <code>PATH</code>, you can also check method contracts via <code>csxx prove examples/VerifiedArithmetic</code>.</p>
        </article>
        </div>
        <p class="downloads">{link(preview.source + "/editors/vscode/README.md", "Set up VS Code and LSP")}
        {link("../compatibility/", "C# 14 compatibility")}
        {link("../examples/", "Runnable example projects")}</p>"""


def controls(label, options=None):
    select = ""
    if options:
        select = '<label>Topic<select><option value="">All topics</option>' + "".join(
            f'<option value="{value}">{h(name)}</option>' for value, name in options.items()) + "</select></label>"
    return (f'<div class="filters" hidden><label>{label}<input type="search" autocomplete="off"></label>'
            f'{select}<output aria-live="polite"></output></div>')


def guide_paths():
    paths = [p for p in sorted((ROOT / "docs").glob("*.md")) if p.name != "README.md"]
    paths.append(ROOT / "editors/vscode/README.md")
    return paths


def guides(preview):
    cards = []
    for path in guide_paths():
        doc = read(path)
        title = re.search(r"^# (.+)$", doc, re.M)[1].strip(" `")
        topics = re.findall(r"^## (.+)$", doc, re.M)
        terms = sorted(set(re.findall(r"CSXX\d{4}", doc)))
        summary = " · ".join(topics[:4] + terms).replace("`", "")
        rel = path.relative_to(ROOT).as_posix()
        kind = DOC_KINDS[rel]
        # Public installer pins move on main after a release is verified.
        source = REPO + "/blob/main" if rel == "docs/install.md" else preview.source
        cards.append(
            f'<article data-row data-kind="{kind}" data-keywords="{h(" ".join(topics[4:]))}">'
            f'<span class="doc-path">{h(rel)}</span>'
            f'<h3>{link(source + "/" + rel, title)}</h3><p>{h(summary)}</p></article>'
        )
    branch = f'<p class="provenance">{preview.provenance()}</p>'
    if preview.public_fallback:
        branch += (f'<p class="downloads">{link(preview.source + "/docs/install.md", "Install " + preview.release_tag)}'
                   f'{link(REPO + "/blob/" + preview.release_tag + "/docs/language.md", "Public language guide")}'
                   f'{link(preview.source + "/docs/stability.md#upgrading-from-037", "Migrate from 0.37")}'
                   f'{link(preview.source + "/docs/quality-results.md", "Qualification results")}</p>')
    if preview.published and not preview.public_fallback:
        branch += (f'<div class="switch" role="group" aria-label="Documentation links" hidden '
                   f'data-docs="{preview.source}/"><button type="button" aria-pressed="true">{TAG}</button>'
                   f'<button type="button" aria-pressed="false" data-main="{REPO}/blob/main/">View on main</button></div>'
                   '<p>Titles and search index come from the release tag. Switch to main to open '
                   'the corresponding files on the development branch. The installation guide always follows the public installer pins.</p>')
    commands = re.findall(r"^\| `(csxx [^`]+)` \| (.*) \|$", README, re.M)
    rows = "".join(f'<tr><td><code>{h(k)}</code></td><td>{h(v)}</td></tr>' for k, v in commands)
    return (branch + controls("Filter by title, section, or diagnostic code", DOC_LABELS)
            + f'<section class="cards">{"".join(cards)}</section>'
            + f'<h2 id="cli">CLI reference</h2>'
            + f'<div class="table-wrap"><table><thead><tr><th>Command</th><th>Result</th></tr></thead>'
            + f'<tbody>{rows}</tbody></table></div>')


def language_rows():
    # The first table in compatibility.md is the authoritative summary.
    lines = read(ROOT / "docs/compatibility.md").splitlines()
    start = lines.index("| Area | Supported behavior | Boundaries and differences |") + 2
    rows = []
    for line in lines[start:]:
        if not line.startswith("| "):
            break
        area, syntax, limits = re.sub(r"\[([^]]+)\]\([^)]+\)", r"\1", line[2:-2]).split(" | ")
        rows.append(f'<tr data-row data-kind="boundary"><th scope="row">{h(area)}</th>'
                    f'<td>{h(syntax)}</td><td>{h(limits)}</td></tr>')
    if not rows:
        raise ValueError("Missing compatibility matrix")
    return re.sub(r"`([^`]+)`", r"<code>\1</code>", "".join(rows))


def compatibility(preview):
    labels = {"match": "Same output", "reject": "Both reject", "unsupported": "Known difference"}
    cases = json.loads(read(ROOT / "tests/compatibility/cases.json"))
    # A public SDK manifest cannot attest to the newer fixtures on main.
    scope = ""
    status = "<th>Status</th>"
    evidence = "Verified" if preview.compatibility else "Unverified"
    cell = f'<td class="muted-cell">{evidence}</td>'
    if preview.public_fallback:
        status = cell = ""
        scope = (f'<p>The table lists expectations on <code>main</code>. See the '
                 f'{link(preview.source + "/docs/quality-results.md#four-host-results", "tested revisions and results")} '
                 f'or the {link(REPO + "/blob/" + preview.release_tag + "/docs/compatibility.md", preview.release_tag + " compatibility guide")}.</p>')
    rows = []
    for kind, title in labels.items():
        for name, expectation in sorted(cases[kind].items()):
            test = f"tests/compatibility/{kind}/{name}.csxx"
            if not (ROOT / test).is_file():
                raise ValueError(f"Missing fixture {test}")
            codes = " · ".join(expectation[k] for k in ("roslyn", "csxx") if k in expectation)
            source = link(f"{preview.source}/{test}", name.replace("_", " "))
            rows.append(
                f'<tr data-row data-kind="{kind}"><td>{source}</td>'
                f'<td><span class="dot dot-{kind}"></span>{title}</td>'
                f'<td class="muted-cell">{h(codes) or "—"}</td>'
                f'{cell}</tr>'
            )
    counts = " · ".join(f"{len(cases[k])} {v.lower()}" for k, v in labels.items())
    return f"""<p class="provenance">{preview.provenance()}</p>
        <p>CSharpX accepts a subset of C# 14/15 source syntax. It cannot load CLR assemblies or NuGet packages.
        Positional record classes and structs support <code>with</code> copies and nested patterns.
        Structs can satisfy generic interface constraints. Assigning a struct directly to an interface
        variable reports <code>CSXX2003</code>. See the {link(preview.source + "/docs/compatibility.md", "language and library matrix")}.</p>
        <h2>Roslyn differential suite</h2>
        <p>{len(rows)} cases · {counts}</p>
        <p>The suite compares program output in Debug and Release and records both diagnostic codes for shared rejections.</p>
        {scope}
        {controls("Search fixtures, features, or diagnostic codes", {**labels, "boundary": "Language and library limits"})}
        <details class="boundaries"><summary>Language and library boundaries</summary>
        <table><thead><tr><th>Area</th><th>Supported</th><th>Boundaries and differences</th></tr></thead>
        <tbody>{language_rows()}</tbody></table></details>
        <div class="scroll" tabindex="0" role="region" aria-label="Comparison cases">
        <table><thead><tr><th>Fixture</th><th>Expected</th><th>Diagnostics</th>{status}</tr></thead>
        <tbody>{"".join(rows)}</tbody></table></div>"""


# Keep the commands that can start long-running listeners separate from the
# bounded examples used by check.py. All projects are covered by verify_sdk.py.
SAMPLES = {
    "Hello": ("Print a greeting", "Minimal console entry point with no extra inputs.", OUTPUT),
    "ByteSearch": ("Scan and hash a UTF-8 route", "Find the first control byte with IndexOfAnyInRange and hash the borrowed slice with XxHash32.",
                   "Route bytes 18\nXXH32 3682637423"),
    "Utf8Fields": ("Parse signed UTF-8 fields", "Decode comma-separated integers directly from UTF-8 bytes into a stack-allocated Span<int>.",
                   "Entries 5\nReceived 165\nShipped 25\nNet 140"),
    "VerifiedArithmetic": ("Check contracts with Z3", "Run scalar methods whose preconditions, postconditions, loop invariant, and decreasing measure can be proved via csxx prove.",
                           "Requested 11, accepted 8, counted 8."),
    "BatchTotals": ("Sum station readings", "Stream lines through a bounded collection, match positional records, and format kilograms with N2.",
                    "1,595.50 kg, 1 rejected"),
    "ParcelDesk": ("Route a parcel manifest", "Match nested property patterns to assign a delivery lane or send incomplete addresses to review.",
                   "1 bike\n2 van\n3 depot\n4 review"),
    "InvoiceJournal": ("Group invoices by account", "Pass nested records over a JSON channel while custom equality preserves account identity across a rename.",
                       "2 invoices, 1 account, 1075 cents."),
    "RewardPoints": ("Calculate reward points", "Decode cent amounts generically and run a single fused array pass for filtering and checked totals.", "Reward points = 92"),
    "ByteViews": ("Slice an array without copying", "Observe a later array write through a borrowed ReadOnlySpan<byte> slice.", "63\n65\nTrue"),
    "LeasedCopy": ("Copy a stream with pooled memory", "Hold one rented buffer across await and verify the output bytes. Pass two file paths after -- to copy files.",
                   "Verified 131073 bytes with one pooled buffer"),
    "PacketEditor": ("Frame a packet in place", "Insert and strip a header with overlap-safe Span<byte> copies inside one stackalloc buffer.",
                     "Frame 43580600017F80FEFF62\nPayload 00017F80FEFF"),
    "AbiProbe": ("Call C11 functions", "Verify signed, unsigned, and floating-point calls across the native C ABI boundary.",
                 "ABI calls passed"),
    "FrameInspector": ("Validate a PNG header", "Verify the PNG signature and IHDR CRC32, then calculate 64-bit RGBA16 buffer bytes.",
                       "1920 x 1080\nIHDR CRC32 E8D3C143\nRGBA16 buffer 16588800 bytes"),
    "FileHash": ("Compute Adler-32 checksums", "Hash a nine-byte sample in memory, or pass file paths after --.", "300286872"),
    "AsyncCopy": ("Copy streams asynchronously", "Transfer data with await using and bounded buffers. Pass source and new destination paths after -- for files.", "Verified 131077 bytes in memory"),
    "Channels": ("Stream through a bounded channel", "Send 1,000 integers through an eight-slot Channel<int> with async backpressure.", "Processed 1000 items, sum 500500"),
}


def examples(preview):
    standalone = []
    for name, (title, context, expected) in SAMPLES.items():
        source = link(f"{preview.source}/examples/{name}/Program.csxx", "Source")
        standalone.append(
            f"""<article id="{name}"><span class="example-meta">examples/{h(name)}</span><h2>{h(title)}</h2><p>{h(context)} {source}</p>
            {code(f'csxx run examples/{name} --release')}<p class="out-caption">Output</p><pre class="example-out"><samp>{h(expected)}</samp></pre></article>"""
        )

    services = []
    for name, heading, app, client, result in [
        ("CapacityApi", "Bound concurrent HTTP work", "8090 4 1",
         'Http -- http://127.0.0.1:8090/sum "[40,2]"',
         "Returns count 2 and sum 42. Runs four active handlers and rejects excess load with HTTP 503. Stop with POST /stop."),
        ("ConcurrentApi", "Aggregate readings with event waits", "8090 1",
         'Http -- http://127.0.0.1:8090/reports "[7,-2,12]"',
         "Returns count 3 and sum 17 while pairing asynchronous readers over an in-memory event channel."),
        ("InventoryApi", "Reserve stock idempotently", "stock.db 8091", "InventoryClient --release -- 8091 7 3",
         "Start with a new SQLite file. Repeat the client call, then omit 7 3 to read 61 units available. Cancel with 8091 7 --cancel and stop with Ctrl+C."),
        ("StoreApi", "Race eight edits on one SQLite row", "notes.db 8090", "NotesClient --release -- 8090",
         "One revision commits in WAL mode and seven receive HTTP 409. Restart with the same database file to verify persistence."),
    ]:
        extra = " SQLite headers are also required." if name in ("StoreApi", "InventoryApi") else ""
        services.append(
            f"""<article id="{name}"><span class="example-meta">examples/{h(name)}</span><h2>{h(heading)}</h2><p>Start the server in one terminal and run the client
            in another on IPv4 loopback with disposable data. Ubuntu requires <code>libcurl4-openssl-dev</code> for the client.{extra}</p>
            {code(f'csxx run examples/{name} --release -- {app}')}{code(f'csxx run examples/{client}')}
            <p>{result} {link(f"{REPO}/tree/{preview.commit}/examples/{name}", "Directory")}</p></article>"""
        )

    services.append(
        f"""<article id="OrdersApi"><span class="example-meta">examples/OrdersApi · HTTPS + PostgreSQL</span><h2>Authenticated HTTPS order service</h2>
        <p>Builds a native service with pooled async <code>libpq</code> transactions, OpenSSL 3 TLS rotation, scoped JWT checks, rate limits, and graceful shutdown.</p>
        {code("csxx build examples/OrdersApi --release")}
        <p>See {link(preview.source + "/examples/OrdersApi/README.md", "local cluster tests")}
        and the {link(preview.source + "/docs/service-operations.md", "operator guide")}.</p></article>"""
    )

    return (
        f'<p>Run any project below from a writable SDK copy or repository checkout with <code>csxx</code> on <code>PATH</code>. '
        f'The first {len(SAMPLES)} programs run to completion without network setup.</p>'
        f'<h2>Standalone programs</h2><div class="example-grid">{"".join(standalone)}</div>'
        f'<h2>Local HTTP, HTTPS, and database services</h2><div class="example-grid">{"".join(services)}</div>'
    )


def releases(preview):
    editor = ""
    if f"csharpx-{preview.extension}.vsix" in preview.assets:
        editor = (f'<p>Pair SDK {h(preview.sdk_version)} with '
                  f'{link("../download/#vscode", "VS Code extension " + preview.extension)}.</p>')
    if not preview.published or preview.public_fallback:
        stage = "Development"
    elif "-beta." in preview.sdk_version:
        stage = "Public beta"
    elif "-alpha." in preview.sdk_version:
        stage = "Alpha"
    elif "-rc." in preview.sdk_version:
        stage = "Release candidate"
    else:
        stage = "Release"
    return f"""<p class="provenance">{preview.provenance()}</p>
        {editor}
        <div class="changelog">
        <article id="rc-4">
            <div class="ver-col"><strong>1.0.0-rc.4</strong><span>Internal rehearsal</span>
                <span><time datetime="2026-12-28">28 December 2026</time></span></div>
            <div>
                <h2>Upgrade and rollback passed on four hosts</h2>
                <p>The {link(REPO + "/actions/runs/52320718785", "upgrade from 0.42 to RC.4")} and rollback
                preserved SQLite and PostgreSQL data on Linux x64, Windows x64, Intel Mac and Apple Silicon.
                Both test builds were unsigned.</p>
                <dl class="qualification" aria-label="Results per build">
                    <div><dt>Native tests</dt><dd>2,834</dd></div>
                    <div><dt>Roslyn cases</dt><dd>345</dd></div>
                    <div><dt>Release checks</dt><dd>21 of 25</dd></div>
                </dl>
                <p>Each build passed 20 release checks in CI and one in a separate VS Code desktop trial.
                The Linux order service ran for one hour of the required 24. Publisher signing, public
                download verification and five independent first-use trials also remain open.</p>
                <p>{link(REPO + "/actions/runs/52213945357", "0.42 CI")} · {link(REPO + "/actions/runs/52205258719", "RC.4 CI")} ·
                {link(preview.source + "/docs/quality-results.md", "Tested revisions and results")} ·
                {link(preview.source + "/docs/roadmap.md#release-decision", "Requirements for 1.0")}</p>
            </div>
        </article>
        <article id="development">
            <div class="ver-col"><strong>{TAG}</strong><span>{stage}</span></div>
            <div>
                <h2>0.38–0.42 compatibility and release checks</h2>
                <p>Source bundles retain their build settings. Immutable arrays snapshot external inputs.
                An <code>async ValueTask</code> failure before suspension surfaces at <code>await</code>.
                A native task result can be taken once.</p>
                <p>With 0.42, <code>build</code> and <code>publish</code> report absolute paths even for a relative
                output directory. With 0.37, pass an absolute directory to <code>--output</code>.</p>
                <p>{link(preview.source + "/docs/stability.md#upgrading-from-037", "Migrate from 0.37")} ·
                {link(preview.source + "/docs/release-rehearsal.md#review-the-rc4-runs", "Review the release rehearsal")} ·
                {link("../contribute/", "Build from source")}</p>
            </div>
        </article>
        <article>
            <div class="ver-col"><strong>0.37.0-beta.1</strong><span>Public beta</span></div>
            <div>
                <h2>HTTP streaming, bare-metal builds, SIMD and async results</h2>
                <p><strong>Production &gt;8 MiB HTTP payloads &amp; zero-buffering chunked streaming:</strong> Removed the fixed 8 MiB HTTP body limit across
                {link(preview.source + "/docs/http-server.md", "HttpListener")} and {link(preview.source + "/docs/http-async.md", "HttpClient")}.
                <code>MaxRequestBodyBytes</code>, <code>MaxResponseBodyBytes</code>, and <code>HttpClient.MaxResponseContentBufferSize</code> now scale up to
                <code>int.MaxValue</code> (~2 GiB), <code>HttpListener</code> reassembles incoming <code>Transfer-Encoding: chunked</code> uploads,
                <code>HttpResponseStream</code> (<code>StartChunked[Async]</code>, <code>StartStream[Async]</code>, <code>SendStream[Async]</code>, <code>SendFile[Async]</code>)
                streams arbitrary gigabyte payloads in 64 KiB chunks over HTTP and OpenSSL 3 HTTPS with zero whole-file buffering, and <code>HttpClient</code> adds
                <code>ByteArrayContent</code>, <code>GetBytes[Async]</code>, <code>PostBytesAsync</code>, and <code>PutBytesAsync</code>.</p>
                <p><strong>Zero-cost value traits, stack sum types, generalized spans &amp; linear RAII:</strong> <code>struct</code>, <code>readonly struct</code>, and
                <code>record struct</code> types implement interfaces with zero boxing via generic monomorphization (<code>where T : struct, IInterface</code>),
                including C# 11 <code>static abstract</code> / <code>static virtual</code> members. Assigning a struct to an interface variable requires boxing and reports <code>CSXX2003</code>.
                Added stack-allocated <code>Option&lt;T&gt;</code> and <code>Result&lt;T, TError&gt;</code> with exhaustive <code>switch</code> checking (<code>CSXX2036</code>),
                generalized {link(preview.source + "/docs/byte-views.md", "Span<T> and ReadOnlySpan<T>")} over arbitrary structs, user-defined <code>ref struct</code> views
                with Roslyn two-level <code>scoped</code> escape analysis, and compile-time <code>[MustDispose]</code> linear RAII tracking (<code>CSXX2034</code> / <code>CSXX2035</code>).</p>
                <p><strong>Zero-<code>libc</code> <code>Kernel (--bare-metal)</code> profile, hardware layout &amp; SIMD:</strong> Added a fourth runtime profile
                (<code>&lt;RuntimeProfile&gt;Kernel&lt;/RuntimeProfile&gt;</code> or <code>--bare-metal</code>, {link(preview.source + "/docs/memory.md", "memory profiles")})
                linking zero <code>libc</code>/OS symbols across bare-metal (<code>aarch64-unknown-none</code>, <code>x86_64-unknown-none</code>,
                <code>riscv64gc-unknown-none-elf</code>) and UEFI (<code>x86_64-unknown-uefi</code>)
                targets with <code>--linker-script</code>, <code>[LinkerSection]</code>, <code>[PanicHandler]</code>, and <code>NativeMemory.SetAllocator</code>.
                Added <code>[StructLayout(LayoutKind.Explicit, Pack, Size)]</code> / <code>[FieldOffset]</code>, <code>[InlineArray(N)]</code>, <code>unsafe fixed</code>,
                <code>System.Threading.Volatile</code>, and LLVM-lowered <code>Vector128&lt;T&gt;</code> / <code>Vector256&lt;T&gt;</code> SIMD intrinsics
                (<code>Sse2</code>, <code>Avx2</code>, <code>AdvSimd</code> with <code>--cpu</code> / <code>&lt;TargetCpu&gt;</code>).</p>
                <p><strong>Inline async results, Source Generators, <code>.csxxlib</code> ThinLTO/PGO, <code>csxx fuzz</code>, LSP &amp; Z3 struct/span proofs:</strong>
                Added <code>ValueTask</code> / <code>ValueTask&lt;T&gt;</code>, caller-frame coroutine fusion, <code>yield return</code> iterators,
                <code>IAsyncEnumerable&lt;T&gt;</code> (<code>await foreach</code>), <code>ImmutableArray&lt;T&gt;</code>, <code>NativeArena</code> with <code>O(1)</code> <code>Move()</code>,
                <code>Task.RunScoped</code> ({link(preview.source + "/docs/tasks.md", "native tasks")}), deterministic <code>&lt;SourceGenerator&gt;</code> modules
                (<code>.csxx</code> &amp; <code>wasm32-wasip1</code>), <code>[JsonSerializable]</code> <code>JsonSerializerContext</code> ({link(preview.source + "/docs/json.md", "JSON guide")}),
                and pure <code>const</code> functions. Upgraded incremental HIR caching to survive declaration reordering and line shifts, added preview
                <code>.csxxlib</code> source and bitcode bundles (<code>--emit-csxxlib</code> &amp; <code>&lt;CsxxLibReference&gt;</code>), <code>--lto=thin|full</code>,
                <code>--pgo-generate</code>/<code>--pgo-use</code>, <code>--sanitize=address|thread|undefined</code>, coverage-guided <code>csxx fuzz</code> (<code>[FuzzTarget]</code>),
                LSP Semantic Tokens, Inlay Hints, and Quick-Fix Code Actions ({link(preview.source + "/editors/vscode/README.md", "editor guide")}), and extended
                {link(preview.source + "/docs/proofs.md", "csxx prove")} to value <code>struct</code>s, struct <code>[Invariant]</code>, <code>Span&lt;T&gt;</code> bounds/slices, and <code>--bare-metal</code>.</p>
            </div>
        </article>

        <article>
            <div class="ver-col"><strong>0.36.0</strong><span>Public beta</span></div>
            <div>
                <h2>Public beta 0.36: Native OS systems pack, 3 memory profiles (Managed / Hybrid / --no-gc), Native AOT COM Interop, and expanded C# 14 &amp; BCL</h2>
                <p><strong>Native OS &amp; systems programming across Linux, macOS, and Windows:</strong> Added target- and profile-aware C# conditional compilation
                (<code>#define</code>, <code>#undef</code>, <code>#if</code>, <code>#elif</code>, <code>#else</code>, <code>#endif</code>, <code>#region</code>, <code>#error</code>, <code>#warning</code>, and <code>&lt;DefineConstants&gt;</code>),
                <code>System.OperatingSystem</code>, <code>RuntimeInformation</code>, and <code>[DllImport(..., SetLastError = true)]</code> with immediate LLVM call-site
                <code>errno</code>/<code>GetLastError()</code> capture via <code>Marshal.GetLastPInvokeError()</code>. Added raw <code>System.Net.Sockets</code>
                (<code>Socket</code> with IPv4/IPv6 TCP, UDP <code>SendTo</code>/<code>ReceiveFrom</code>, <code>AF_UNIX</code> Unix Domain Sockets, zero-copy <code>Span&lt;byte&gt;</code> transfers,
                <code>NetworkStream</code>, <code>TcpClient</code>, <code>TcpListener</code>, <code>UdpClient</code>), cross-platform <code>System.IO.Pipes</code>
                (<code>NamedPipeServerStream</code> and <code>NamedPipeClientStream</code>), interactive streaming <code>Process.Start</code> with redirected
                <code>stdin</code>/<code>stdout</code>/<code>stderr</code> pipes, timeouts, and <code>Kill()</code>, zero-copy <code>System.IO.MemoryMappedFiles</code>
                (<code>AsSpan()</code>, <code>AsPointer()</code>, and named shared memory), <code>FileInfo</code>/symlinks/hardlinks/<code>UnixFileMode</code>/<code>FileStream.Lock</code>,
                and Windows <code>Microsoft.Win32.Registry</code> ({link(preview.source + "/docs/compatibility.md", "compatibility matrix")}).</p>
                <p><strong>Three memory profiles (<code>Managed</code>, <code>Hybrid</code>, <code>Freestanding --no-gc</code>):</strong> Select
                <code>&lt;MemoryProfile&gt;Managed|Hybrid|Freestanding&lt;/MemoryProfile&gt;</code> (or <code>--memory-profile</code> / <code>--no-gc</code>).
                <code>Hybrid</code> adds 64-byte-aligned generational <code>NativeBuffer&lt;T&gt;</code> with deterministic <code>using</code> disposal,
                zero-copy cross-task <code>Move()</code>, and <code>NativeMemory</code>; <code>Freestanding</code> enforces a compile-time GC-free subset (<code>CSXX2031</code>)
                and links a standalone zero-GC C runtime ({link(preview.source + "/docs/memory.md", "memory profiles")}).</p>
                <p><strong>Native AOT Windows COM Interop &amp; C# 14 / BCL mega-pack:</strong> Added zero-reflection LLVM vtable COM interop with
                <code>[ComImport]</code>, <code>[Guid]</code>, <code>[InterfaceType]</code>, <code>[CoClass(typeof(T))]</code>, direct <strong><code>new IMyComInterface()</code></strong> activation,
                <code>QueryInterface</code> casts and <code>as</code>, <code>[PreserveSig]</code>, <code>LPWStr</code>/<code>BStr</code>/<code>VariantBool</code> marshaling,
                <code>COMException</code>, and deterministic <code>using</code> RCW <code>Release()</code> across all three memory profiles ({link(preview.source + "/docs/native-abi.md", "native ABI & COM guide")}).
                Expanded C# 14 and the BCL with <code>const</code>, <code>static T()</code>, <code>: this(...)</code> constructor chaining, <code>in</code>/<code>params</code>/optional parameters,
                raw strings (<code>&quot;&quot;&quot;...&quot;&quot;&quot;</code>), reference downcasts and <code>expr!</code>, target-typed <code>new(...)</code>, collection expressions,
                <code>Random.Shared</code>, <code>MathF</code>, <code>BitConverter</code>, <code>Convert</code>, <code>BitOperations</code>, full 16/32/64-bit LE/BE <code>BinaryPrimitives</code>,
                <code>Path</code>/<code>Directory</code>, and <code>Queue&lt;T&gt;</code>/<code>Stack&lt;T&gt;</code>/<code>PriorityQueue&lt;TElement, TPriority&gt;</code>.</p>
            </div>
        </article>

        <article>
            <div class="ver-col"><strong>0.35.0 – 0.35.1</strong><span>Public beta</span></div>
            <div>
                <h2>First public beta: .NET-familiar CLI with csxx clean, auto-bounded build cache, C FFI 2.0, Web 2.0, and 10-target AOT</h2>
                <p><strong>Public beta release, <code>csxx clean</code> &amp; bounded build cache:</strong> CSharpX ships its public beta toolchain with
                <code>csxx new console</code> (defaulting to <code>Console.WriteLine("Hello, World!");</code> with
                <code>&lt;ImplicitUsings&gt;enable&lt;/ImplicitUsings&gt;</code> and <code>&lt;Nullable&gt;enable&lt;/Nullable&gt;</code>) and
                <code>--use-program-main</code>, <code>csxx new classlib</code>, <code>csxx clean</code> (<code>--cache</code> / <code>--all</code>),
                <code>csxx publish</code>, <code>csxx watch</code>, <code>csxx add package</code> / <code>reference</code>,
                <code>global using</code>, top-level helper functions, automatic stale-ABI cache sweeping with a 512 MiB default cache cap,
                plus Homebrew, WinGet, and PEP 427 Python <code>.whl</code> distributions.</p>
                <p><strong>Observability &amp; debugging:</strong> Managed exceptions now capture full call-chain frames in
                <code>Exception.StackTrace</code> and <code>Exception.ToString()</code> with source files, line numbers,
                cross-thread <code>async</code>/<code>await</code> stitching, and <code>CSXX_STACK_TRACE=1</code> stderr traces.
                Debug builds emit full local-variable DWARF metadata (<code>.dSYM</code> on macOS) and CodeView <code>.pdb</code> symbols on Windows.</p>
                <p><strong>C# 14 &amp; standard library:</strong> Added nullable value types <code>T?</code>, 128-bit financial <code>decimal</code>,
                <code>char</code>/<code>sbyte</code>/<code>short</code>/<code>ushort</code>, <code>struct</code> constructors and methods,
                instance <code>async</code> methods, deep-immutable <code>record</code> transfer across <code>Channel&lt;T&gt;</code> and queues,
                and built-in <code>HashSet&lt;T&gt;</code>, <code>StringBuilder</code>, <code>TimeSpan</code>/<code>DateTimeOffset</code>/<code>Guid</code>,
                deterministic <code>Regex</code>, <code>Environment</code>, and child <code>Process</code> ({link(preview.source + "/docs/language.md", "language guide")}).</p>
                <p><strong>C FFI 2.0 &amp; Cloud-Native Web Server 2.0:</strong> Expanded {link(preview.source + "/docs/native-abi.md", "native interop")}
                with <code>IntPtr</code>/<code>UIntPtr</code>, <code>void*</code>/<code>T*</code> and <code>-&gt;</code>, target-aware C ABI struct-by-value coercion,
                <code>[UnmanagedCallersOnly]</code> C callbacks, dynamic <code>dlopen</code>/<code>LoadLibraryW</code>, and <code>Marshal</code>.
                Upgraded {link(preview.source + "/docs/http-server.md", "HttpServer")} with explicit <code>0.0.0.0</code> and IPv6 binding,
                a <code>kqueue</code>/<code>epoll</code> reactor scaling to 65,536 slots, binary <code>RawBody</code>, Multipart uploads,
                URL/query binding, real-time SSE (<code>HttpEventStream</code>), and full-duplex RFC 6455 WebSockets (<code>HttpWebSocket</code>).</p>
                <p><strong>Cross-compilation, SemVer lockfiles &amp; LSP:</strong> <code>csxx build --target &lt;triple&gt;</code> and
                <code>csxx emit-ir --target &lt;triple&gt;</code> target Linux, macOS, and Windows (<code>x86_64</code> and <code>aarch64</code>),
                freestanding <code>wasm32-unknown-unknown</code>, <code>wasm32-wasip1</code>, <code>aarch64-apple-ios</code>, and <code>aarch64-linux-android</code>.
                {link(preview.source + "/docs/packages.md", "Source packages")} add SemVer dependency resolution and deterministic <code>csxx.lock</code> files,
                while the {link(preview.source + "/editors/vscode/README.md", "LSP server")} adds debounced live type-checking, Find References, and cross-file Rename.</p>
                <p><strong>Throughput &amp; runtime optimizations:</strong> Release builds emit an inline 1–9 digit fast path for
                {link(preview.source + "/docs/utf8-parsing.md", "Utf8Parser.TryParse and byte-span TryParse")},
                eliminate redundant bounds checks on guarded struct and reference vectors, and validate ASCII stream blocks
                64 bits at a time. Combined with checked
                {link(preview.source + "/docs/byte-views.md#reading-a-little-endian-word", "BinaryPrimitives.ReadUInt64LittleEndian")},
                the million-row {link(preview.source + "/benchmarks/workload-vector/throughput.md", "serial and eight-worker log benchmarks")}
                match or exceed <code>rustc -O2</code> on the tested host.
                {link(preview.source + "/docs/gc-pause.md", "Task-transferred scalar array reuse")} and
                {link(preview.source + "/docs/latency.md#testing-queue-draining-in-034", "StoreApi writer queue draining")}
                remain available as opt-in experiments with accompanying {link(preview.source + "/formal/README.md", "Lean 4 models")}.</p>
            </div>
        </article>

        <article>
            <div class="ver-col"><strong>0.31 – 0.33</strong><span>Development</span></div>
            <div>
                <h2>Eight-worker scheduling, eight-type spans, and byte search</h2>
                <p>0.33 added {link(preview.source + "/benchmarks/workload-vector/multicore.md", "eight-worker file partition benchmarks")},
                {link(preview.source + "/docs/codegen33.md", "call-graph LLVM attribute propagation")}, and optional per-heap
                {link(preview.source + "/docs/gc-pause.md", "GC pause-target feedback")}.</p>
                <p>0.32 expanded {link(preview.source + "/docs/byte-views.md", "Span<T> and ReadOnlySpan<T>")} to eight scalar types,
                added <code>IndexOfAnyInRange</code> and <code>XxHash32.HashToUInt32</code> (<a href="../examples/#ByteSearch">ByteSearch</a>),
                and enabled {link(preview.source + "/docs/codegen32.md", "small-helper inlining and guarded collection indexing")}.
                0.31 introduced zero-allocation UTF-8 decimal parsing (<a href="../examples/#Utf8Fields">Utf8Fields</a>) and
                {link(preview.source + "/docs/bounds-checks.md", "counted-loop bounds elimination")}.</p>
            </div>
        </article>

        <article>
            <div class="ver-col"><strong>0.30</strong><span>Development</span></div>
            <div>
                <h2>Contract proofs, closed ELF verification, and nested patterns</h2>
                <p>With Z3 installed, {link(preview.source + "/docs/proofs.md", "csxx prove and --prove")} check
                <code>[Requires]</code>, <code>[Ensures]</code>, <code>[Invariant]</code>, and <code>[Decreases]</code> on scalar methods
                (<a href="../examples/#VerifiedArithmetic">VerifiedArithmetic</a>). Optional flags replay certificates in Lean 4.24,
                check LLVM IR call sites, and verify exact instruction bytes for
                {link(preview.source + "/docs/closed-programs.md", "closed Linux x86-64 ELF binaries")}.</p>
                <p>Language additions include nested property patterns (<a href="../examples/#ParcelDesk">ParcelDesk</a>),
                positional record patterns, bounded <code>BlockingCollection&lt;T&gt;</code> timeouts, invariant <code>N2</code> formatting
                (<a href="../examples/#BatchTotals">BatchTotals</a>), and <code>--print-path</code> / <code>--json</code> build output
                ({link(preview.source + "/docs/first-run.md", "first-run guide")}).</p>
            </div>
        </article>

        <article>
            <div class="ver-col"><strong>0.29.1</strong><span>Earlier preview</span></div>
            <div>
                <h2>Generic positional records and Windows SQLite durability</h2>
                <p>Try <a href="../examples/#InvoiceJournal">InvoiceJournal</a> for
                {link(preview.source + "/docs/language.md#generic-records-and-members", "generic positional records")},
                constructor delegation, instance fields, custom key equality, and
                {link(preview.source + "/docs/json.md#positional-records", "nested JSON")}.
                Queues reuse vacated slots and channel readers copy strings outside the scheduler lock.
                StoreApi verifies FULL or EXTRA SQLite synchronization; review the
                {link(preview.source + "/docs/windows-store-0291.md", "Windows write latency report")} before sizing a volume.</p>
            </div>
        </article>

        <article>
            <div class="ver-col"><strong>0.20 – 0.28</strong><span>Earlier previews</span></div>
            <div>
                <h2>PostgreSQL, incremental builds, fused queries, memory pools, and C ABI</h2>
                <p><a href="../examples/#OrdersApi">OrdersApi</a> runs asynchronous
                {link(preview.source + "/docs/postgres.md", "PostgreSQL queries, transactions, and pool leases")}
                with scoped JWTs, rate limits, TLS rotation, metrics, and graceful drain
                ({link(preview.source + "/docs/service-operations.md", "operator guide")},
                {link(preview.source + "/docs/latency.md", "Windows latency diagnostics")}).
                <a href="../examples/#InventoryApi">InventoryApi</a> tests idempotent reservations while
                <a href="../examples/#StoreApi">StoreApi</a> reuses a dedicated SQLite writer connection
                ({link(preview.source + "/docs/performance.md#sqlite-writer-reuse-in-026", "paired latency measurements")}).
                Set <code>CSXX_GC_PROCESS_REUSE_BYTES</code> to cap cross-heap object caches and
                <code>CSXX_GC_PROFILE_MODE=summary</code> to bound profile size
                ({link(preview.source + "/docs/backend-stability.md", "backend test guide")}).</p>
                <p>Incremental builds reuse parsed trees, typed methods, and compiled objects; inspect cache hits with
                <code>CSXX_BUILD_TRACE=1</code> or bypass them with <code>--no-cache</code>
                ({link(preview.source + "/docs/incremental-builds.md", "incremental-builds.md")}).
                <a href="../examples/#RewardPoints">RewardPoints</a> fuses filtered array projections and throws
                <code>OverflowException</code> on integer <code>Sum</code> overflow ({link(preview.source + "/docs/functions.md", "query semantics")}).</p>
                <p>Configure <code>MaxBufferedBytes</code> and <code>ListenBacklog</code> on the loopback listener
                (<a href="../examples/#CapacityApi">CapacityApi</a>, {link(preview.source + "/docs/listener-profile.md", "request timings")},
                {link(preview.source + "/docs/listener-capacity.md", "scheduled arrivals")}).
                Hold byte slices across awaits with {link(preview.source + "/docs/byte-memory.md", "Memory<byte>")},
                <code>ReadOnlyMemory&lt;byte&gt;</code>, and <code>MemoryPool&lt;byte&gt;.Shared</code> in
                <a href="../examples/#LeasedCopy">LeasedCopy</a> ({link(preview.source + "/docs/stream-memory.md", "stream lifetime rules")}).
                Slice arrays or bounded <code>stackalloc</code> buffers with {link(preview.source + "/docs/byte-views.md", "ReadOnlySpan<byte>")}
                and <code>Span&lt;byte&gt;</code> (<a href="../examples/#PacketEditor">PacketEditor</a>), and check C11 prototypes and struct layouts
                with <code>csxx emit-header</code> and <code>csxx abi</code> ({link(preview.source + "/docs/native-abi.md", "native ABI guide")}).</p>
            </div>
        </article>
        </div>

        <h2>Upgrade and rollback</h2>
        <p>Review <a href="../compatibility/">known differences</a> and back up project files and service data.
        Extract each new SDK version into its own folder and test it by full path before changing <code>PATH</code>.
        To roll back, restore the previous <code>PATH</code> entry and project backup, run <code>csxx doctor</code>, and rebuild with <code>--no-cache</code>.</p>
        <p class="downloads">{link(REPO + "/releases", "GitHub releases")}
        {link("../download/", "Current SDK archives")}</p>"""


def contribute(preview):
    return f"""<p>Install current stable Rust, Clang 15+, and a host linker. On Ubuntu, add
        <code>libcurl4-openssl-dev</code> and <code>libsqlite3-dev</code>. Clone the repository and build <code>{h(VERSION)}</code>:</p>
        {code(SOURCE)}
        <h2>Run checks locally</h2>
        {code("cargo fmt --all -- --check" + chr(10) + "cargo clippy --locked --all-targets -- -D warnings" + chr(10) + "cargo test --locked" + chr(10) + "PYTHONPATH=tools python3 -B site/check.py --compiler target/release/csxx")}
        <p>Bug reports should include a small <code>.csxx</code> file, the exact command run, expected and actual output,
        host OS, and <code>csxx doctor</code> output with personal paths removed.</p>
        <p class="downloads">{link(REPO + "/issues/new?template=bug_report.yml", "Report a bug")}
        {link(REPO + "/blob/main/docs/CONTRIBUTING.md", "Contribution guide")}
        {link("../benchmarks/", "Reproduce benchmarks")}</p>"""


class Links(HTMLParser):
    """Validate local references using the project Pages URL prefix."""

    def __init__(self, document):
        super().__init__()
        self.ids = set()
        self.links = []
        self.feed(document)
        self.close()

    def handle_starttag(self, tag, attrs):
        values = dict(attrs)
        if "id" in values:
            key = values["id"]
            if key in self.ids:
                raise ValueError(f"Duplicate ID {key}")
            self.ids.add(key)
        for attr in ("href", "src", "aria-controls"):
            if attr in values:
                self.links.append(("#" if attr == "aria-controls" else "") + values[attr])


def validate(files, preview):
    pages = {name: Links(value) for name, value in files.items() if name.endswith(".html")}
    for name, page in pages.items():
        for ref in page.links:
            url = urlsplit(ref)
            if url.scheme == "https":
                if ref.startswith(f"{REPO}/releases/download/"):
                    asset = ref.removeprefix(preview.download_url + "/")
                    if asset not in preview.assets:
                        raise ValueError(f"{name} references unverified asset {ref}")
                continue
            if url.scheme or url.netloc or url.path.startswith("/"):
                raise ValueError(f"Unsupported link {ref}")
            dest = url.path or posixpath.basename(name)
            if dest.endswith("/"):
                dest += "index.html"
            dest = posixpath.normpath(posixpath.join(posixpath.dirname(name), dest))
            if dest not in files or (url.fragment and (dest not in pages or url.fragment not in pages[dest].ids)):
                raise ValueError(f"{name} has broken link {ref}")


def build(manifest=None, reports=None, public_manifest=None):
    preview = Preview(manifest, public_manifest)
    files = {name: read(SITE / name) for name in ("compiler.svg", "mark.svg", "style.css", "site.js")}
    files["CNAME"] = "csharpx.org\n"
    summary, results = benchmarks(reports, files, preview.benchmark_commit, preview.sdk_version)
    pages = {
        "": ("A native systems language with C# syntax", home(preview, summary)),
        "download": ("Download the SDK", downloads(preview)),
        "start": ("Get started", start(preview)),
        "docs": ("Documentation", guides(preview)),
        "compatibility": ("C# compatibility", compatibility(preview)),
        "benchmarks": ("Benchmarks", results),
        "examples": ("Examples", examples(preview)),
        "releases": ("Release notes", releases(preview)),
        "contribute": ("Contribute", contribute(preview)),
    }
    for slug, (title, body) in pages.items():
        base = "../" if slug else "./"
        nav = "".join(f'<a href="{base}{key}/"'
                      + (' aria-current="page"' if slug == key else '') + f'>{label}</a>'
                      for key, label in NAV.items())
        nav += f'<a class="external" href="{REPO}">GitHub</a>'
        if slug:
            body = (f'<div class="wrap page"><div class="page-header">'
                    f'{preview.versions(base)}'
                    f'<h1>{title}</h1></div>{body}</div>')
        files[slug + "/index.html" if slug else "index.html"] = template(
            "layout.html", base=base, nav=nav, body=body, title=f"CSharpX — {title}",
            description=f"{title}. CSharpX compiles C#-style source to native executables with LLVM.")
    validate(files, preview)
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, help="verified release JSON from the publishing workflow")
    parser.add_argument("--public-manifest", type=Path, help="verified latest public release JSON for main builds")
    parser.add_argument("--benchmarks", type=Path, help="directory with source.json and measured reports")
    parser.add_argument("--output", type=Path, default=ROOT / "target/site")
    args = parser.parse_args()
    files = build(args.manifest, args.benchmarks, args.public_manifest)
    if args.output.exists() and any(args.output.iterdir()):
        parser.error("Choose a fresh output directory to avoid publishing stale data")
    for name, content in files.items():
        path = args.output / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    print(f"Checked internal links and wrote {len(files)} static files to {args.output}")


if __name__ == "__main__":
    main()
