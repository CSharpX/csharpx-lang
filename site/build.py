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
NAV = {"download": "Download", "start": "Start", "docs": "Docs", "examples": "Examples",
       "benchmarks": "Benchmarks"}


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


HELLO = snippet("csxx new HelloWorld")
OUTPUT = snippet("Hello, CSharpX!")
SOURCE = snippet("git clone https://github.com/CSharpX/")


class Preview:
    """A trusted, published manifest from the workflow. No live network lookups."""

    def __init__(self, manifest):
        self.assets = {}
        self.commit = "main"
        self.compatibility = self.homebrew = False
        self.published = bool(manifest)
        if not manifest:
            return
        data = json.loads(read(manifest))
        if data["version"] != VERSION or not re.fullmatch("[a-f0-9]{40}", data["commit"]):
            raise ValueError("Manifest must identify the checked-out SDK version and a commit")
        if type(data["run_id"]) is not int or data["run_id"] < 1:
            raise ValueError("Invalid CI run ID")
        self.date = datetime.fromisoformat(data["published_at"].replace("Z", "+00:00")).date()
        self.run = f'{REPO}/actions/runs/{data["run_id"]}'
        self.commit = data["commit"]
        self.compatibility = data.get("compatibility") is True
        self.homebrew = data.get("homebrew") is True
        installers = packages.candidate_installers()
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

    def has(self, os):
        return any(f"csharpx-sdk-{VERSION}-{host}.zip" in self.assets
                   for label, host in HOSTS.items() if label.startswith(os))

    def provenance(self):
        if not self.published:
            return "Development snapshot · No verified release manifest supplied."
        return (f'{link(RELEASE, TAG)} · Published {self.date} · '
                f'{link(REPO + "/commit/" + self.commit, self.commit[:10])} · '
                f'{link(self.run, "Build and CI")}')


def installation(preview):
    if not preview.published:
        return "", (f'<p>Preview downloads are unavailable for this build. '
                    f'{link("./contribute/", "Build from source")} with Rust and Clang.</p>')
    public = f"{REPO}/releases/download/v{packages.public_version()}"
    buttons, panels = [], []
    for name, label, os in (("macos", "macOS", "macOS"), ("linux", "Linux", "Ubuntu"),
                            ("windows", "Windows", "Windows")):
        buttons.append(f'<button aria-controls="{name}">{label}</button>')
        recipe = ""
        script = "install.ps1" if name == "windows" else "install.sh"
        if not preview.has(os):
            recipe = "<p>No SDK is available for this platform.</p>"
        elif name == "macos" and preview.homebrew:
            recipe = code(snippet("brew install csharpx/")) + "<p>Use Homebrew with Xcode Command Line Tools.</p>"
        elif {script, "SHA256SUMS"} <= preview.assets.keys():
            if name == "windows":
                command = snippet("Invoke-WebRequest")
                hint = "Use PowerShell on Windows x64. This adds a private LLVM-MinGW toolchain."
            else:
                command = snippet("curl -fsSLO ")
                hint = "On Ubuntu 24.04 x64, --with-tools uses sudo to install native dependencies."
                if name == "macos":
                    command = command.replace(" --with-tools", "")
                    hint = "Install Xcode Command Line Tools first."
            if command.count(f"{public}/{script}") != 1:
                raise ValueError(f"Stale README download for {script}")
            # The source tree still targets the previous public release.
            # Use the script whose digest was checked against this manifest.
            command = command.replace(public, DOWNLOAD)
            recipe = code(command) + f'<p>{hint} Use an empty folder. {link(DOWNLOAD + "/" + script, "Download installer for review")}</p>'
        else:
            recipe = '<p>Use the matching ZIP on the <a href="./download/">downloads page</a>.</p>'
        panels.append(f'<article id="{name}"><h4>{label}</h4>{recipe}</article>')
    return ('<div class="switch" role="group" aria-label="Choose a platform" hidden>'
            + "".join(buttons) + "</div>", "".join(panels))


def home(preview, summary):
    platforms, install = installation(preview)
    version = (f'<a class="version external" href="{RELEASE}">{TAG}</a>' if preview.published
               else f'<span class="version">{TAG} · development</span>')
    return template("index.html", version=version, source=preview.source, platforms=platforms,
                    install=install, quickstart=code(HELLO), greeting=h(OUTPUT), performance=summary)


def downloads(preview):
    assets = preview.assets
    cards = []
    names = {label: f"csharpx-sdk-{VERSION}-{host}.zip" for label, host in HOSTS.items()}
    extension = json.loads(read(ROOT / "editors/vscode/package.json"))["version"]
    names.update({"VS Code extension": f"csharpx-{extension}.vsix",
                  "Routing library": f"CSharpX.Routing.{VERSION}.csxxpkg",
                  "Unix installer": "install.sh", "PowerShell installer": "install.ps1",
                  "Checksum list": "SHA256SUMS"})
    for label, name in names.items():
        if name in assets:
            item = assets[name]
            details = (f'{link(DOWNLOAD + "/" + name, name)}'
                       f'<p>{item["size"]:,} bytes</p><details><summary>SHA-256</summary>'
                       f'<code>{item["sha256"]}</code></details>')
        elif label in HOSTS:
            details = "<p>No verified archive available.</p>"
        else:
            continue
        cards.append(f"<article><h3>{label}</h3>{details}</article>")
    return f"""<p>{preview.provenance()}</p>
        <p>For automatic setup, use the <a href="../#install">platform selector</a>.
        Manual ZIPs require Clang 15+, system headers and a linker. Extract once, add the SDK’s
        <code>bin</code> directory to PATH and follow the <a href="../start/">first run guide</a>.</p>
        <section class="cards">{"".join(cards)}</section>
        <h2>Native requirements</h2>
        <p>Use Xcode Command Line Tools on macOS. On Ubuntu, install <code>clang build-essential</code>,
        plus <code>libcurl4-openssl-dev</code> for HTTP clients and <code>libsqlite3-dev</code> for SQLite.
        On Windows use LLVM and Visual Studio C++ Build Tools with the Windows SDK in a developer shell,
        or choose the PowerShell installer’s private toolchain when available.</p>
        <h2>Check your download</h2>
        <p>Compare the archive’s SHA-256 with the checksum list using <code>shasum -a 256</code> on macOS,
        <code>sha256sum</code> on Linux or <code>Get-FileHash</code> on Windows. A matching checksum
        can detect damage. This preview has no independent publisher signature.</p>
        <p>{link(REPO + "/blob/main/docs/install.md", "Offline setup and removal")} ·
        {link("../releases/", "Upgrade and rollback")}</p>"""


def start(preview):
    return f"""<h2>01 · Check the toolchain</h2>
        <p><a href="../download/">Install the SDK</a> and open a terminal in a writable folder outside the SDK.
        The doctor checks compilation and native linking. Formatting also needs <code>clang-format</code>.</p>
        {code('csxx doctor')}
        <h2>02 · Create and run</h2>
        {code(HELLO)}<p>The program prints <samp>{h(OUTPUT)}</samp>.</p>
        <p>Open <code>HelloWorld/Program.csxx</code> and change the greeting.</p>
        {code(read(ROOT / 'examples/Hello/Program.csxx').strip())}
        <h2>03 · Build a standalone program</h2>
        {code('csxx check HelloWorld' + chr(10) + 'csxx build HelloWorld --release')}
        <p>Run <code>./HelloWorld/bin/Release/HelloWorld</code> on Unix or
        <code>.\\HelloWorld\\bin\\Release\\HelloWorld.exe</code> in PowerShell.
        Try running the binary from another directory. The executable can still need system libraries,
        but it can run without the SDK or Clang.</p>
        <h2>04 · Find an error</h2>
        <p>Change the call to <code>int number = "hello";</code> and run <code>csxx check HelloWorld</code>.
        Read the file and line in the type diagnostic. Use <code>int number = 42;</code> instead,
        print the value and run the project again. Checking alone works without Clang.</p>
        <p>{link(preview.source + "/editors/vscode/README.md", "Configure VS Code")} ·
        {link("../compatibility/", "Check language differences")} · {link("../examples/", "Try another project")}</p>"""


def controls(label, options=None):
    select = ""
    if options:
        select = '<label>Category<select><option value="">All categories</option>' + "".join(
            f'<option value="{value}">{h(name)}</option>' for value, name in options.items()) + "</select></label>"
    return (f'<div class="filters" hidden><label>{label}<input type="search" autocomplete="off"></label>'
            f'{select}<output aria-live="polite"></output></div>')


def guides(preview):
    cards = []
    paths = sorted((ROOT / "docs").glob("*.md")) + [ROOT / "editors/vscode/README.md"]
    for path in paths:
        doc = read(path)
        title = re.search(r"^# (.+)$", doc, re.M)[1].strip(" `")
        topics = re.findall(r"^## (.+)$", doc, re.M)
        terms = sorted(set(re.findall(r"CSXX\d{4}", doc)))
        summary = " · ".join(topics[:4] + terms).replace("`", "")
        rel = path.relative_to(ROOT).as_posix()
        # Public installer pins move on main after a release is verified.
        source = REPO + "/blob/main" if rel == "docs/install.md" else preview.source
        cards.append(f'<article data-row data-keywords="{h(" ".join(topics[4:]))}">'
                     f'<h3>{link(source + "/" + rel, title)}</h3><p>{h(summary)}</p></article>')
    branch = f'<p>{preview.provenance()} · {link(REPO + "/tree/main/docs", "Development docs (main)")}</p>'
    if preview.published:
        branch += (f'<div class="switch" role="group" aria-label="Documentation links" hidden '
                   f'data-docs="{preview.source}/"><button aria-pressed="true">{TAG}</button>'
                   f'<button aria-pressed="false" data-main="{REPO}/blob/main/">View on main</button></div>'
                   '<p>Guide titles and search results use the release snapshot. Select main to open '
                   'the corresponding source files on the development branch.</p>')
    commands = re.findall(r"^\| `(csxx [^`]+)` \| (.*) \|$", README, re.M)
    rows = "".join(f'<tr><td><code>{h(k)}</code></td><td>{h(v)}</td></tr>' for k, v in commands)
    return (branch + controls("Find a guide, section or diagnostic code")
            + f'<section class="cards">{"".join(cards)}</section>'
            + f'<h2 id="cli">Command reference</h2><table><tbody>{rows}</tbody></table>')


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
    rows = []
    for kind, title in labels.items():
        for name, expectation in sorted(cases[kind].items()):
            test = f"tests/compatibility/{kind}/{name}.csxx"
            if not (ROOT / test).is_file():
                raise ValueError(f"Missing fixture {test}")
            codes = " · ".join(expectation[k] for k in ("roslyn", "csxx") if k in expectation)
            source = link(f"{preview.source}/{test}", name.replace("_", " "))
            evidence = "Verified" if preview.compatibility else "Unverified"
            rows.append(f'<tr data-row data-kind="{kind}"><td>{source}</td><td>{title}</td>'
                        f'<td>{h(codes) or "—"}</td><td>{evidence}</td></tr>')
    counts = " · ".join(f"{len(cases[k])} {v.lower()}" for k, v in labels.items())
    return f"""<p>CSharpX supports a subset of C# 14 source syntax. Projects use native libraries
        and cannot load CLR assemblies or NuGet packages. Positional record classes and structs
        support fields, delegating constructors and typed equality. Try invariant
        <code>N2</code> formatting and bounded blocking queue waits. Record inheritance
        and culture selection remain unsupported.
        See the {link(preview.source + "/docs/compatibility.md", "language and library matrix")}.</p>
        <h2>Roslyn comparisons</h2><p>{len(rows)} cases · {counts}</p><p>{preview.provenance()}</p>
        <p>Verification checks a fixture’s expected behavior. An empty difference group covers only the programs in this suite. Shared rejections list both compilers’ diagnostic codes.</p>
        {controls("Search features, examples or codes", {**labels, "boundary": "Language and library limits"})}
        <details class="boundaries"><summary>Language and library limits</summary>
        <table><thead><tr><th>Area</th><th>Supported</th><th>Differences</th></tr></thead>
        <tbody>{language_rows()}</tbody></table></details>
        <div class="scroll" tabindex="0" role="region" aria-label="Comparison cases">
        <table><thead><tr><th>Source</th><th>Expected</th><th>Diagnostics</th><th>Check</th></tr></thead>
        <tbody>{"".join(rows)}</tbody></table></div>"""


# Keep the commands that can start long-running listeners separate from the
# bounded examples used by check.py. All projects are covered by verify_sdk.py.
SAMPLES = {
    "Hello": ("Print a greeting", "No inputs or additional dependencies.", OUTPUT),
    "BatchTotals": ("Sum station readings", "Feed a worker through a bounded collection, match positional records and print kilograms with N2 formatting.",
                    "1,595.50 kg, 1 rejected"),
    "ParcelDesk": ("Route a parcel manifest", "Use nested property patterns to select a delivery route or flag a missing address for review.",
                   "1 bike\n2 van\n3 depot\n4 review"),
    "InvoiceJournal": ("Group invoices by account", "Send a nested record batch through a JSON channel. Custom equality keeps the account ID stable across a rename.",
                       "2 invoices, 1 account, 1075 cents."),
    "RewardPoints": ("Calculate reward points", "A generic decoder reads payments in cents. A single array pass filters and totals qualifying purchases.", "Reward points = 92"),
    "ByteViews": ("Inspect a packet without copying", "A byte slice reflects a later change to the source array.", "63\n65\nTrue"),
    "LeasedCopy": ("Copy and verify a binary stream", "Rent one buffer and verify a short final block. For files, pass a source path and a new destination after --.",
                   "Verified 131073 bytes with one pooled buffer"),
    "PacketEditor": ("Edit a binary packet in place", "Add and remove a header using overlapping byte spans in a stack buffer.",
                     "Frame 43580600017F80FEFF62\nPayload 00017F80FEFF"),
    "AbiProbe": ("Call C from a native executable", "Checks signed and unsigned limits, mixed arguments and floating-point results.",
                 "ABI calls passed"),
    "FrameInspector": ("Check a PNG header", "Checks CRC32 and estimates RGBA16 storage. Pass a PNG path after -- to inspect a file.",
                       "1920 x 1080\nIHDR CRC32 E8D3C143\nRGBA16 buffer 16588800 bytes"),
    "FileHash": ("Hash a byte stream", "The default input is nine bytes in memory. Pass paths after -- for files.", "300286872"),
    "AsyncCopy": ("Copy asynchronously", "Uses two memory streams. For files pass two paths. The destination must be new.", "Verified 131077 bytes in memory"),
    "Channels": ("Bound work in flight", "One producer sends 1,000 values through an eight-slot channel.", "Processed 1000 items, sum 500500"),
}


def examples(preview):
    parts = ['<p>Run these commands in a writable copy of the extracted SDK or a checkout with '
             f'<code>csxx</code> on PATH. The first {len(SAMPLES)} examples need only the native build tools.</p>']
    for name, (title, context, expected) in SAMPLES.items():
        source = link(f"{preview.source}/examples/{name}/Program.csxx", f"{name} source")
        parts.append(f"""<article id="{name}"><h2>{title}</h2><p>{h(context)} {source}</p>
            {code(f'csxx run examples/{name} --release')}<p>Expected output</p><pre><samp>{h(expected)}</samp></pre></article>""")
    for name, heading, app, client, result in [
        ("CapacityApi", "Keep work bounded", "8090 4 1",
         'Http -- http://127.0.0.1:8090/sum "[40,2]"',
         "Expect a count of 2 and sum of 42. This example runs four handlers and rejects excess work with HTTP 503. Stop it with POST /stop."),
        ("ConcurrentApi", "Summarize a batch of readings", "8090 1",
         'Http -- http://127.0.0.1:8090/reports "[7,-2,12]"',
         'The response contains a count of 3 and a sum of 17. This in-memory service exits after one request.'),
        ("InventoryApi", "Reserve stock once across retries", "stock.db 8091", "InventoryClient --release -- 8091 7 3",
         "Start with a new file. Repeat the client command, then omit 7 3 to see 61 units available. Cancel with 8091 7 --cancel. Stop the service with Ctrl+C."),
        ("StoreApi", "Race eight edits on a note", "notes.db 8090", "NotesClient --release -- 8090",
         "One edit commits. Seven return HTTP 409. Stop with Ctrl+C and restart with the same database to recover the note."),
    ]:
        parts.append(f"""<article id="{name}"><h2>{heading}</h2><p>Start the server, then run the client
            in another terminal. Use disposable data on IPv4 loopback. There is no TLS or authentication.
            On Ubuntu install the libcurl development headers for the client. {"The server also needs SQLite headers." if name in ("StoreApi", "InventoryApi") else ""}</p>
            {code(f'csxx run examples/{name} --release -- {app}')}{code(f'csxx run examples/{client}')}
            <p>{result} {link(f"{REPO}/tree/{preview.commit}/examples/{name}", f"{name} source")}</p></article>""")
    parts.append(f"""<article id="OrdersApi"><h2>Run an HTTPS order service</h2>
        <p>Build a native service with PostgreSQL transactions, scoped JWTs and rate limits.
        Running it needs OpenSSL 3, libpq, a test database and TLS files.</p>
        {code("csxx build examples/OrdersApi --release")}
        <p>See the {link(preview.source + "/examples/OrdersApi/README.md", "setup and isolated tests")}
        and the {link(preview.source + "/docs/service-operations.md", "operator guide")}.</p></article>""")
    return "".join(parts)


def releases(preview):
    return f"""<p>{preview.provenance()}</p>
        <h2>{TAG} · {"Alpha" if preview.published else "Development"}</h2>
        <p>Use <a href="../examples/#InvoiceJournal">InvoiceJournal</a> to try
        {link(preview.source + "/docs/language.md#generic-records-and-members", "generic positional records")},
        constructor delegation, instance fields, custom key equality and
        {link(preview.source + "/docs/json.md#positional-records", "nested JSON")}.
        The VS Code extension recognizes record members.</p>
        <p>Queues reuse vacated slots and channel readers can copy a removed string
        after releasing the scheduler lock. StoreApi explicitly sets and verifies
        FULL or EXTRA synchronization before writing to SQLite.
        Review the {link(preview.source + "/docs/windows-store-0291.md", "Windows write latency results")}
        before choosing a deployment volume. Occasional WAL sync delays remain an open issue.</p>
        <h2>Earlier preview features</h2>
        <p><a href="../examples/#OrdersApi">OrdersApi</a> awaits
        {link(preview.source + "/docs/postgres.md", "PostgreSQL queries, transactions and pool leases")}.
        Try scoped JWT permissions, fixed-window limits, TLS certificate rotation,
        JSON metrics and graceful shutdown. See the
        {link(preview.source + "/docs/service-operations.md", "operator guide")}
        for the limits of this preview. StoreApi adds a prepared statement cache and
        {link(preview.source + "/docs/latency.md", "Windows latency diagnostics")}.</p>
        <p>Retry a reservation with <a href="../examples/#InventoryApi">InventoryApi</a>.
        <a href="../examples/#StoreApi">StoreApi</a> reuses a private SQLite writer connection.
        See the {link(preview.source + "/docs/performance.md#sqlite-writer-reuse-in-026", "paired latency measurements")}.
        Set <code>CSXX_GC_PROCESS_REUSE_BYTES</code> to bound cached small objects across heaps.
        Use <code>CSXX_GC_PROFILE_MODE=summary</code> with a fresh profile path to bound diagnostic storage.
        See the {link(preview.source + "/docs/backend-stability.md", "backend test guide")}
        for concurrency, rollback, restart and memory checks.</p>
        <p>Repeat a build to reuse parsed files, checked methods and native objects.
        Use <code>CSXX_BUILD_TRACE=1</code> to inspect reuse or <code>--no-cache</code>
        to compare a fresh compile. See the {link(preview.source + "/docs/incremental-builds.md", "cache and linking guide")}.
        The editor tracks document versions and discards stale results.</p>
        <p>Infer sequence elements from a lambda or method group returning an
        array or list. Try <a href="../examples/#RewardPoints">RewardPoints</a>
        to see a filtered array projection and checked sum in one pass.
        Integer <code>Sum</code> now throws <code>OverflowException</code>
        at the first overflowing addition. See the
        {link(preview.source + "/docs/functions.md", "query semantics")}.</p>
        <p>Configure <code>MaxBufferedBytes</code> and <code>ListenBacklog</code> on the
        {link(preview.source + "/docs/http-server.md", "loopback listener")}.
        Try <a href="../examples/#CapacityApi">CapacityApi</a> and compare
        {link(preview.source + "/docs/listener-profile.md", "per-request timings")}
        with {link(preview.source + "/docs/listener-capacity.md", "scheduled arrivals")}.</p>
        <p>Keep byte ranges across awaits with {link(preview.source + "/docs/byte-memory.md", "Memory<byte>")}
        and <code>ReadOnlyMemory&lt;byte&gt;</code>. Rent a buffer from <code>MemoryPool&lt;byte&gt;.Shared</code>
        and use it with <code>ReadAsync</code> and <code>WriteAsync</code>.
        Try <a href="../examples/#LeasedCopy">LeasedCopy</a> and inspect the
        {link(preview.source + "/docs/stream-memory.md", "stream lifetime rules")}.</p>
        <p>Use <code>uint</code> and <code>ulong</code> for unsigned values.
        <code>checked</code> arithmetic and conversions report overflow, while
        <code>unchecked</code> allows integer wraparound. Try
        {link(preview.source + "/examples/FrameInspector/Program.csxx", "FrameInspector")}.</p>
        <p>Use {link(preview.source + "/docs/byte-views.md", "ReadOnlySpan<byte>")}
        and <code>Span&lt;byte&gt;</code> to slice arrays or bounded <code>stackalloc</code>
        buffers. Try overlap-safe copying in <a href="../examples/#PacketEditor">PacketEditor</a>.
        Both view types are limited to synchronous code.</p>
        <p>Generate scalar C prototypes with <code>csxx emit-header</code> and compare
        C and LLVM record layouts on the host with <code>csxx abi</code>.
        See the {link(preview.source + "/docs/native-abi.md", "native ABI guide")}.</p>
        <p>Language behavior, runtime interfaces and source packages can change. Review the
        <a href="../compatibility/">known differences</a> and rebuild applications and native
        dependencies together. Use VS Code extension version {h(json.loads(read(ROOT / "editors/vscode/package.json"))["version"])}.</p>
        <h2>Upgrade and rollback</h2>
        <p>Keep a working project backup and the previous SDK. Extract another version in a separate
        directory. Test the new compiler by its full path before updating PATH. To roll back, restore
        the previous path and project backup, run <code>csxx doctor</code> and rebuild.</p>
        <p>{link(REPO + "/releases", "Published versions on GitHub")} · {link("../download/", "Current assets")}</p>"""


def contribute(preview):
    return f"""<p>Install stable Rust, Clang and a native linker. On Ubuntu, add the libcurl and
        SQLite development packages. From a Unix shell, follow the repository’s build instructions.</p>
        {code(SOURCE)}
        <h2>Run the checks</h2>
        {code("cargo fmt --all -- --check" + chr(10) + "cargo clippy --locked --all-targets -- -D warnings" + chr(10) + "cargo test --locked")}
        <p>When reporting a problem, provide a small source file, the exact command and expected
        output, your operating system and <code>csxx doctor</code> output. Remove sensitive paths
        and data first.</p>
        <p>{link(REPO + "/issues/new?template=bug_report.yml", "File a bug")} ·
        {link(REPO + "/blob/main/docs/CONTRIBUTING.md", "Contribution guide")} ·
        {link("../benchmarks/", "Reproduce a benchmark")}</p>"""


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
                    asset = ref.removeprefix(DOWNLOAD + "/")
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


def build(manifest=None, reports=None):
    preview = Preview(manifest)
    files = {name: read(SITE / name) for name in ("compiler.svg", "mark.svg", "style.css", "site.js")}
    summary, results = benchmarks(reports, files, preview.commit, VERSION)
    pages = {
        "": ("A native systems language with C# syntax", home(preview, summary)),
        "download": ("Download the SDK", downloads(preview)),
        "start": ("Run your first program", start(preview)),
        "docs": ("Documentation", guides(preview)),
        "compatibility": ("C# compatibility", compatibility(preview)),
        "benchmarks": ("Benchmarks", results),
        "examples": ("Example projects", examples(preview)),
        "releases": ("Release notes", releases(preview)),
        "contribute": ("Contribute to CSharpX", contribute(preview)),
    }
    for slug, (title, body) in pages.items():
        base = "../" if slug else "./"
        nav = "".join(f'<a href="{base}{key}/"'
                      + (' aria-current="page"' if slug == key else '') + f'>{label}</a>'
                      for key, label in NAV.items())
        nav += f'<a class="external" href="{REPO}">GitHub</a>'
        if slug:
            body = (f'<div class="wrap page"><a href="../releases/" class="version">{TAG}</a>'
                    f'<h1>{title}</h1>{body}</div>')
        files[slug + "/index.html" if slug else "index.html"] = template(
            "layout.html", base=base, nav=nav, body=body, title=f"CSharpX — {title}",
            description=f"{title}. CSharpX compiles C#-style source to native executables with LLVM.")
    validate(files, preview)
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, help="verified release JSON from the publishing workflow")
    parser.add_argument("--benchmarks", type=Path, help="directory with source.json and measured reports")
    parser.add_argument("--output", type=Path, default=ROOT / "target/site")
    args = parser.parse_args()
    files = build(args.manifest, args.benchmarks)
    if args.output.exists() and any(args.output.iterdir()):
        parser.error("Choose a fresh output directory to avoid publishing stale data")
    for name, content in files.items():
        path = args.output / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
    print(f"Checked internal links and wrote {len(files)} static files to {args.output}")


if __name__ == "__main__":
    main()
