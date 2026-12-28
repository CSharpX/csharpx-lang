"""Offline verification and native OrdersApi qualification using one reviewed Linux SDK."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parent


def require(value, why):
    if not value:
        raise ValueError(why)


def inputs():
    pins = json.loads((ROOT / 'identity.json').read_bytes())
    for name, expected in pins["files"].items():
        file = ROOT / name
        require(file.is_file() and not file.is_symlink() and file.resolve().is_relative_to(ROOT) and
                hashlib.sha256(file.read_bytes()).hexdigest() == expected, f"Changed kit file {name}")
    return pins


def inspect(pins, source):
    sys.path.insert(0, str(source / 'tools'))
    import check_release
    import package_managers as packages
    from qualify_sdk import checkout
    from release_evidence import identity, read
    from verify_publisher import checksums
    from sdk_artifacts import digest
    review = read(ROOT / 'review.json')
    decision = review["decision"]
    revision = pins["revision"]
    require(checkout() == dict(revision=revision, dirty=False), "Wrong or dirty source checkout")
    require(review['revision'] == revision and review["run"] == pins["run"] and
            review["version"] == pins["version"] == packages.version() and
            review["branch"] == pins["branch"] and review["schema"] == 1 and
            decision["source"] == dict(revision=revision, verified=True, dirty=False) and
            decision['ci_verified'] is True and not decision["errors"] and
            check_release.ci_verified(decision, pins['minimum_seconds_per_mode'], pins['minimum_linux_orders']),
            "Unexpected CI workload or revision")
    if review["rehearsal"]:
        import rc_metadata
        require(review["rehearsal"] == rc_metadata.verify(), "Wrong RC metadata")
    else:
        require(review["branch"] == "main", "Unapproved branch")
    require(digest(ROOT/'SHA256SUMS') == review["manifest_sha256"], "Wrong manifest")
    sdk = identity(ROOT, packages.TARGETS["linux"], pins["version"])
    manifest = checksums((ROOT/'SHA256SUMS').read_bytes(), pins["version"])
    require(sdk == pins["sdk"] and sdk['sha256'] == manifest[sdk['file']], "Unexpected SDK package")
    reports = [row for row in decision["observations"] if row["host"] == packages.TARGETS["linux"]
               and row["kind"] == "native"]
    require(len(reports) == 1 and reports[0]["sha256"] == sdk['sha256'], "Wrong native package")
    print("Checked", pins["version"], revision, "from CI", pins["run"], flush=True)
    print("Linux SDK", sdk["sha256"], flush=True)
    return sdk


def review_software(pins, evidence, seconds, *, from_ci=False):
    from qualify_sdk import checkout
    from release_evidence import DAY, read, validate_native, validate_recipe
    report = read(evidence/'report.json')
    require(checkout() == dict(revision=pins['revision'], dirty=False) and
            report["host"] == 'x86_64-unknown-linux-gnu' and report["revision"] == pins["revision"] and
            report["dirty"] is False and report["selected"] ==
            (["http","tasks","backend","orders"] if from_ci else ["orders"]), "Wrong host, revision or suite")
    if from_ci:
        from sdk_artifacts import digest
        rows=read(ROOT/"review.json")["decision"]["observations"]
        linux, = [r for r in rows if r["host"] == report["host"] and r["kind"] == "native"]
        require(linux["report_sha256"] == digest(evidence/"report.json"), "CI report mismatch")
    checks = validate_native(evidence, report, pins["sdk"])
    validate_recipe(report, checks)
    data = checks["orders"]
    require(data["qualified"] is (seconds == DAY) and data["waves"] == seconds and
            data['seconds'] >= seconds and data['responses'] == seconds * 17, "Short OrdersApi run")
    summary = read(evidence/'orders/status.json')
    samples = read(evidence/'orders/samples.json')
    with ZipFile(ROOT / pins['sdk']['file']) as z:
        files = {p:hashlib.sha256(z.read(Path(pins['sdk']['file']).stem+"/examples/"+p)).hexdigest()
                 for p in summary["sources_sha256"]}
    require(len(files) >= 9 and files == summary["sources_sha256"], "Application source mismatch")
    require(summary["driver_sha256"] == report["checks"]["orders"]["driver_sha256"] and
            summary["sample"] == samples[-1] and samples[-1]['seconds'] >= seconds and
            all(a['seconds'] <= b['seconds'] for a,b in zip(samples, samples[1:])), "Inconsistent observations")
    interval = max(1, min(60, seconds // 8))
    expected = sorted({1,seconds,*range(interval, seconds+1, interval)})
    require(len(samples) == len(expected)+1 and
            all(row["phase"] == "load" and row["seconds"] >= idx-1 for row,idx in zip(samples, expected)),
            "Missing or premature samples")
    print(json.dumps(dict(revision=pins['revision'], run=pins['run'], orders=data,
                          postgres=summary["postgres"], restart=summary["restart_verified"],
                          sql=summary["sql_audit"], process_samples=len(samples),
                          max_sessions=max(s['sessions'] for s in samples)), sort_keys=True))
    if from_ci:
        print("Archived CI workload verified. The 24-hour test is separate.")
    elif seconds == DAY:
        print("Verified 24 hours of Linux measurements. Check host isolation separately.")
    else:
        print("Smoke test only. Full endurance remains unverified.")


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("mode", choices=["verify","smoke","run","review"])
    ap.add_argument("directory", nargs="?", type=Path)
    args = ap.parse_args()
    if (args.mode == 'verify') != (args.directory is None):
        ap.error("Provide an evidence directory for smoke, run or review only.")
    if args.mode in ("run","smoke") and args.directory.exists():
        ap.error("Choose a fresh directory. Preserve previous results.")
    pins = inputs()
    with tempfile.TemporaryDirectory(prefix="cx-orders-") as temp:
        source = Path(temp).resolve() / "source"
        subprocess.run(["git","clone","--quiet","--no-tags","--single-branch","--branch",pins["branch"],
                        ROOT/"source.bundle", source],check=True,timeout=120)
        sdk = inspect(pins,source)
        if args.mode == "verify":
            review_software(pins,ROOT/"ci-linux",pins["ci_order_waves"],from_ci=True)
            print("Verified inputs only. This runs no SDK and does not qualify the release.")
            return
        from release_evidence import DAY
        seconds = 8 if args.mode == "smoke" else DAY
        if args.mode != "review":
            from qualify_sdk import machine
            system=machine()
            require(system["host"]=="x86_64-unknown-linux-gnu" and
                    system.get("distribution")=={"ID":"ubuntu","VERSION_ID":"24.04"},
                    "Run on native Ubuntu 24.04 x86_64.")
            require(os.geteuid() != 0, "PostgreSQL initdb needs a non-root user.")
            from with_postgres import programs
            pg = programs(None)
            require(all(shutil.which(cmd) for cmd in ("openssl","clang")), "Missing OpenSSL or Clang")
            print(f"Using PostgreSQL tools from {pg}. Starting {seconds} waves.",flush=True)
            subprocess.run([sys.executable,"-Bu",source/"tools/qualify_sdk.py",ROOT / sdk["file"],
                            "--only","orders","--orders-seconds",str(seconds),"--out",args.directory.resolve()],
                           check=True,cwd=source,env=dict(os.environ, PGBIN=str(pg)))
        require(inputs()==pins, "Kit changed")
        review_software(pins,args.directory.resolve(),seconds)


if __name__ == "__main__":
    main()
