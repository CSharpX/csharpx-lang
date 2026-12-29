"""Read only the named benchmark reports and retain the provenance of each run."""

from html import escape as h
import json
from math import isfinite
import re
from statistics import median

REPO = "https://github.com/CSharpX/csharpx-lang"


def read_json(path):
    if path.is_symlink():
        raise ValueError(f"Expected a regular file: {path}")
    return json.loads(path.read_text(encoding="utf-8"))


def measure(value, digits=2, divisor=1):
    if type(value) not in (int, float) or not isfinite(value) or value < 0:
        raise ValueError("Expected a finite nonnegative measurement")
    return f"{value / divisor:,.{digits}f}"


def table(columns, rows):
    heading = "".join(f"<th>{h(title)}</th>" for title in columns)
    body = "".join("<tr>" + "".join(f"<td>{h(value)}</td>" for value in row) + "</tr>" for row in rows)
    return (f'<div class="scroll" tabindex="0" role="region" aria-label="{h(columns[0])} measurements">'
            f'<table><thead><tr>{heading}</tr></thead><tbody>{body}</tbody></table></div>')


def checked_runs(report, field, name):
    count = report["settings"]["rounds"]
    runs = [r for r in report["runs"] if r[field] == name]
    if not count or sorted(r["round"] for r in runs) != list(range(1, count + 1)):
        raise ValueError(f"Incomplete samples for {name}")
    for key, value in report["medians"][name].items():
        if median(r[key] for r in runs) != value:
            raise ValueError(f"Incorrect median for {name}/{key}")
    return report["medians"][name]


def logs(report):
    size = report["input"]["rows"]
    count = report["rounds"]
    rows = []
    for name in ("CSharpX", "Rust", "NativeAOT"):
        data = report["summary"][name]
        samples = [s for s in report["samples"] if s["program"] == name and s["phase"] == "measured"]
        for mode in ("workload", "empty"):
            if not count or sorted(s["round"] for s in samples if s["mode"] == mode) != list(range(1, count + 1)):
                raise ValueError(f"Incomplete {mode} samples for {name}")
        rss = data["peak_rss_bytes"]
        rows.append([".NET Native AOT" if name == "NativeAOT" else name,
                     measure(data["rows_per_second"]["median"], 0), measure(data["workload_ms"]["median"]),
                     measure(data["empty_ms"]["median"]), measure(rss["median"], 2, 2**20) if rss else "Unavailable",
                     measure(report["build"]["binary_bytes"][name], 0)])
    note = (f"{size:,} rows, {count} measured runs per mode and program. Whole-process elapsed time "
            "includes startup and exit. Empty mode uses the same executable. Sizes exclude system libraries.")
    command = (f"python3 benchmarks/workload.py --csxx \"$(command -v csxx)\" --rows {size} "
               f"--rounds {count} --warmups {report['warmups']}")
    return note, table(["Executable", "Rows/s", "Elapsed ms", "Empty ms", "RSS MiB", "Bytes"], rows), command


def blocks(report):
    size, count = report["rows"], report["rounds"]
    if not size or not count or not re.fullmatch("[a-f0-9]{64}", report["input_sha256"]):
        raise ValueError("Missing log comparison input")
    rows = []
    variants = [("eager", "Line · eager split"), ("original", "Line · optimized split"),
                ("copy", "Block · copy each key"), ("block", "Block · copy on insertion")]
    for key, label in variants:
        if key in {"copy", "eager"} and key not in report["medians"]:
            continue
        m = report["medians"][key]
        rows.append([label, measure(m["rows_per_second"], 0), measure(m["elapsed_ms"]),
                     measure(m["peak_rss_bytes"], 2, 2**20), measure(m["allocated_bytes_per_row"])])
    note = (f"{size:,} rows, {count} rounds. The line variants use the same source with different compiler settings. "
            "The block variants use an explicit byte buffer and vary when they copy a route key. "
            "Managed allocation per row and process peak RSS measure different costs.")
    command = f'python3 benchmarks/log_ab.py --compiler "$(command -v csxx)" --rows {size} --rounds {count}'
    return note, table(["Input strategy", "Rows/s", "Elapsed ms", "RSS MiB", "Allocated B/row"], rows), command


def store(report):
    settings = report["settings"]
    rows = []
    for key, label in (("close", "Close"), ("keep_alive", "Keep-Alive")):
        m = checked_runs(report, "mode", key)
        rows.append([label, measure(m["requests_per_second"], 0), measure(m["p50_ms"]),
                     measure(m["p95_ms"]), measure(m["connections"], 0)])
    note = ("{clients} clients, {workers} workers, {slots} slots, {requests:,} measured requests per round "
            "and {rounds} rounds per mode. Both modes exercise the same local SQLite service. "
            "Timings include client and loopback costs.").format(**settings)
    command = ('python3 benchmarks/store_api.py --compiler "$(command -v csxx)" --clients {clients} '
               '--workers {workers} --slots {slots} --records {records} --rounds {rounds}').format(**settings)
    return note, table(["Connection", "Requests/s", "p50 ms", "p95 ms", "TCP opens"], rows), command


def tasks(report):
    rows = []
    for name in ("baseline", "current"):
        m = checked_runs(report, "variant", name)
        rows.append([report["versions"][name], measure(m["elapsed_ns"], 2, 1e6),
                     measure(m["jobs_per_second"], 0), measure(m["collections"], 0), measure(m["peak_bytes"], 0)])
    note = ("{jobs:,} sequential awaits and {entries:,} retained objects. {rounds} measured runs per version. "
            "Collection counts and peak bytes cover the initial heap only. Set CSXX_BASELINE to the path "
            "of the baseline compiler.").format(**report["settings"])
    command = ('python3 benchmarks/task_gc.py --compiler "$(command -v csxx)" --baseline "$CSXX_BASELINE" '
               '--rounds {rounds} --jobs {jobs} --entries {entries}').format(**report["settings"])
    return note, table(["Compiler", "Elapsed ms", "Jobs/s", "Collections", "Peak bytes"], rows), command


REPORTS = (
    ("log-ab", "Buffered log parsing", blocks),
    ("macos-arm64", "Native log aggregation", logs),
    ("store", "SQLite CRUD", store),
    ("store-small", "SQLite CRUD · smaller batch", store),
    ("task-gc", "Task collection", tasks),
)


def report_name(slug, version):
    # Older local snapshots omitted the patch and prerelease metadata.
    # Read those as historical 0.19 reports only, never as a new release.
    if version is None:
        return f"{slug}-0.19-final.json"
    match = isinstance(version, str) and re.fullmatch(r"(\d+\.\d+)\.\d+(?:-[a-zA-Z0-9.-]+)?", version)
    if not match:
        raise ValueError("Invalid benchmark SDK version")
    return f"{slug}-{match[1]}-final.json"


def check_compilers(report, version):
    # The four report formats record their compiler identities differently.
    # A comparison may deliberately include a distinct baseline compiler.
    compilers = [report.get("settings", {}).get("compiler"),
                 report.get("versions", {}).get("current"),
                 report.get("build", {}).get("versions", {}).get("CSharpX")]
    compilers.extend(build.get("compiler") for key, build in report.get("builds", {}).items()
                     if key != "baseline")
    if any(value is not None and value != f"csxx {version}" for value in compilers):
        raise ValueError("Benchmark compiler does not match source.json")


def benchmarks(directory, files, commit, version):
    empty = "<p>Not measured for this release.</p>"
    intro = (f'<p>Use the <a href="{REPO}/tree/{commit}/benchmarks/workload">benchmark guide</a> '
             'to reproduce the log workload. Measurements describe one machine and input at a time.</p>')
    if directory is None:
        return empty, intro + empty
    source = read_json(directory / "source.json")
    sha = source["commit"]
    if not re.fullmatch("[a-f0-9]{40}", sha):
        raise ValueError("Invalid benchmark commit")
    recorded = source.get("version")
    current = sha == commit and recorded == version
    articles, anchors = [], []
    summary = empty
    for slug, title, render in REPORTS:
        name = report_name(slug, recorded)
        if not (directory / name).is_file():
            continue
        report = read_json(directory / name)
        if recorded is not None:
            check_compilers(report, recorded)
        platform = report.get("platform") or report.get("settings", {}).get("platform") or source.get("platform")
        note, comparison, command = render(report)
        command += f" --output {name}"
        description = f'<p>{h(str(platform or "Platform not recorded"))} · {h(note)}</p>'
        if not articles and current:
            summary = f"<h3>{h(title)}</h3><p>CSharpX {h(version)}</p>{description}{comparison}"
        anchors.append(f'<a href="#{slug}">{h(title)}</a>')
        articles.append(f"""<article id="{slug}"><h2>{h(title)}</h2>{description}{comparison}
            <p><a href="{name}">Raw JSON</a> · <a href="{REPO}/tree/{sha}/benchmarks">Benchmark source</a></p>
            <details><summary>Reproduce this workload</summary><pre><code>{h(command)}</code></pre></details></article>""")
        files[f"benchmarks/{name}"] = json.dumps(report, allow_nan=False, indent=2) + "\n"
    if not articles:
        return empty, intro + empty
    label = recorded or "0.19 (exact SDK version unavailable)"
    note = f'<p>CSharpX {h(label)} · Medians from <a href="{REPO}/commit/{sha}">{sha[:10]}</a>. Build times were not measured.</p>'
    if not current:
        note = empty + "<p>The following results come from a separate source snapshot.</p>" + note
    return summary, intro + note + '<div class="downloads">' + "".join(anchors) + "</div>" + "".join(articles)
