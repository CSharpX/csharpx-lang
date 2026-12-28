"""Assemble a self-contained input set for the Linux OrdersApi trial and check the archive."""
import argparse
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from zipfile import ZipFile, ZIP_DEFLATED, ZipInfo

from qualify_sdk import checkout
from release_evidence import read, identity
from package_managers import TARGETS
from sdk_artifacts import digest, write_json, require, ROOT
sys.path.insert(0,str(ROOT / "tools"))
from verify_ci import verify_assets, verify_proofs, assess


def build(folder, path):
    review=read(folder/"review.json")
    native=folder/"native-ubuntu-24.04"
    preview=folder/"preview-release"
    require(checkout()==dict(revision=review["revision"],dirty=False), "Source checkout differs")
    require(verify_assets(preview)==review["manifest_sha256"], "Wrong manifest")
    verify_proofs(folder/"proof-evidence")
    require(assess(folder,review["minimum_seconds_per_mode"],review["minimum_linux_orders"])==review["decision"],
            "CI evidence changed")
    sdk=identity(preview,TARGETS["linux"],review["version"])
    run=review['run']
    branch=review['branch']
    name=f"orders-{review['version']}-{run}"
    path.mkdir(parents=True,exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="orders-bundle-") as tmp:
        out=Path(tmp)/name
        out.mkdir()
        shutil.copyfile(Path(__file__).with_name("run_orders_kit.py"),out/"orders.py")
        shutil.copyfile(folder/"review.json",out/"review.json")
        shutil.copyfile(preview/"SHA256SUMS",out/"SHA256SUMS")
        shutil.copyfile(preview/sdk["file"],out/sdk["file"])
        shutil.copytree(native,out/"ci-linux")
        subprocess.run(["git","-C",ROOT,"bundle","create",out/"source.bundle","refs/heads/"+branch],
                       timeout=120,check=True)
        r = subprocess.check_output(["git","bundle","list-heads",out/"source.bundle"],text=True)
        require(r.strip()==review["revision"]+" refs/heads/"+branch,"Unexpected Git reference")
        meta={k:review[k] for k in ("version","revision","run","branch","minimum_seconds_per_mode","minimum_linux_orders")}
        orders=read(native/"report.json")["orders_seconds"]
        (out/"README.md").write_text(f"""# CSharpX {review['version']} Linux endurance kit

Use only if you trust the source and have checked the ZIP digest through a trusted channel.
This internal test kit contains an unsigned SDK and source history for commit
`{review['revision']}` from [CI run {run}]({review["url"]}).
The included CI workload covered {orders:,} order waves. It does not qualify a release.

## Check the input

This folder contains a Git bundle of the recorded branch, the exact staged Linux SDK,
its 15-file manifest, the CI review and the native Ubuntu measurements.
With Python 3.9+ and Git, run from this folder.

```sh
python3 -B orders.py verify
```

The checker clones the bundled revision into a temporary folder, validates the
SDK, commit and existing CI measurements, and never launches the SDK in this mode.
The bundle is offline. No GitHub token or access to a production database is needed.

## Start a new trial

Use an isolated native Ubuntu 24.04 x86_64 host that can remain awake for over
24 hours. Run as an unprivileged user. Provide Git, Python 3, Clang, build-essential,
libcurl4-openssl-dev, libsqlite3-dev, OpenSSL 3, libpq5 and the PostgreSQL server and
client tools. Set PGBIN if necessary. Allow loopback access. The harness starts its
own disposable cluster. Keep the session running and retain all output.

```sh
python3 -Bu orders.py smoke evidence-smoke
python3 -Bu orders.py run evidence-day
```

Use a new output directory for every attempt. The smoke check runs eight waves.
The dedicated trial uses one uninterrupted process for 86,400 waves, checks
1,468,800 HTTPS responses, then tests restart and SQL integrity. Inspect progress
in `evidence-day/orders/status.json`. Creating `evidence-day/orders/STOP` interrupts
the run. An interrupted run cannot count, and separate runs cannot be combined.

## Review the result

Keep the entire output directory. To recheck an existing full trial on any host, run

```sh
python3 -B orders.py review evidence-day
```

Record the host assignment separately. From the matching clean checkout, add the
absolute path of the verified full directory to the existing `--native` inputs
when rerunning `tools/check_release.py` per `docs/release-rehearsal.md`.
Keep all other host results, installer reports and the original staged files.
The Linux result cannot substitute for a signature, public verification,
independent users, project upgrades or candidate observation.
""",encoding="utf-8")
        items={p.relative_to(out).as_posix():digest(p) for p in sorted(out.rglob("*")) if p.is_file()}
        write_json(out/"identity.json",dict(**meta,files=items,sdk=sdk,ci_order_waves=orders))
        archive=path/(name+".zip")
        with ZipFile(archive,"x") as z:
            for file in sorted(out.rglob("*")):
                if file.is_file():
                    info=ZipInfo(file.relative_to(out.parent).as_posix(),date_time=(2000,1,1,0,0,0))
                    info.external_attr=0o100644<<16
                    z.writestr(info,file.read_bytes(),compress_type=ZIP_DEFLATED)
        (path/"SHA256SUMS").write_text(digest(archive)+"  "+archive.name+"\n",encoding="ascii")
    with tempfile.TemporaryDirectory(prefix="Verify Orders kit ") as tmp:
        with ZipFile(archive) as z:
            require(z.testzip() is None,"Damaged archive")
            z.extractall(tmp)
        work=Path(tmp)/name
        subprocess.run([sys.executable,"-IBu","orders.py","verify"],cwd=work,check=True,timeout=120)
        script=work/"orders.py"
        r=subprocess.run([sys.executable,"-IBu",script,"review",work/"ci-linux"],cwd=work,capture_output=True,timeout=120)
        require(r.returncode and b"Wrong host, revision or suite" in r.stderr,"Improper short-trial result")
        with (work/sdk["file"]).open("ab") as altered:
            altered.write(b"x")
        r=subprocess.run([sys.executable,"-IBu",script,"verify"],cwd=work,capture_output=True,timeout=120)
        require(r.returncode and b"Changed kit file csharpx-sdk-" in r.stderr,"Unexpected tamper check")
        print("Rejected an incomplete run and a changed SDK. Archive SHA-256",digest(archive))


if __name__=="__main__":
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("review",type=Path)
    ap.add_argument("out",type=Path)
    args=ap.parse_args()
    build(args.review.resolve(),args.out.resolve())
