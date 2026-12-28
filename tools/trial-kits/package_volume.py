"""Package verified Windows StoreApi measurements with the exact inputs needed for physical repeats."""
from pathlib import Path
from hashlib import sha256
import json
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from zipfile import ZipFile,ZipInfo,ZIP_DEFLATED,ZIP_STORED

WORK=Path(__file__).resolve().parent
BASE=WORK.parent
REPO=BASE.parents[1]
CONTROL="345729d56dae1ed51b44c3b73cae6020f18134bb"


def git(*argv):
    return subprocess.check_output(["git","-C",REPO,*argv],timeout=30)


def dump(p,obj):
    p.write_text(json.dumps(obj,sort_keys=True,indent=2,allow_nan=False)+"\n",encoding="utf8",newline="\n")


def read(p):
    return json.loads(p.read_bytes())


def digest(p):
    return sha256(p.read_bytes()).hexdigest()


def place(p,data):
    p.parent.mkdir(exist_ok=True,parents=True)
    with p.open("xb") as f:
        f.write(data)


def create(run,root):
    base=BASE/"ci"/str(run)
    official=read(base/"native-windows-2025/report.json")
    sdk=official["sdk"]
    sha=official["revision"]
    assert official["verified"] and not official["dirty"] and not git("status","--porcelain")
    assert git("rev-parse","HEAD").decode().strip()==sha
    assert CONTROL.encode() in git("show",sha+":.github/workflows/ci.yml")
    packages={}
    for label in ["native-windows-2025","csharpx-windows-2025","store-paired-windows","store-arrivals-windows-2025"]:
        row=read(base/(label+".json"))
        assert row["workflow_run"]["id"]==run and row["workflow_run"]["head_sha"]==sha
        packages[label]={k:row[k] for k in ["id","digest","size_in_bytes"]}
    sdkfile=base/"csharpx-windows-2025"/sdk["file"]
    assert digest(sdkfile)==sdk["sha256"]
    with ZipFile(sdkfile) as z:
        assert sha256(z.read(sdkfile.stem+"/bin/csxx.exe")).hexdigest()==sdk["compiler_sha256"]
    for dest,ref in [("candidate",sha),("baseline",CONTROL)]:
        for name,revision in [("CSharpX.Routing",sha),("StoreApi",ref)]:
            for path in git("ls-tree","-r","--name-only",revision,"--","examples/"+name).decode().splitlines():
                if path.endswith((".csxx",".csxxproj")):
                    place(root/dest/path,git("show",revision+":"+path))
    for folder,names in [("benchmarks","analyze_store_tail store_arrivals store_compare store_crud_gate store_commit_overlap store_paired_arrivals backend_soak store_api"),
                         ("tools","verify_soak verify_store_api")]:
        for name in names.split():
            rel=folder+"/"+name+".py"
            place(root/"candidate"/rel,git("show",sha+":"+rel))
    place(root/"LICENSE",git("show",sha+":LICENSE"))
    for src in ["store-paired-windows","store-arrivals-windows-2025"]:
        for f in sorted((base/src).glob("*.json")):
            if f.name=="store-paced-baseline.json":
                continue
            place(root/"hosted"/f.name,f.read_bytes())
    plan=dict(schema=1,run=run,revision=sha,url="https://github.com/CSharpX/csharpx-lang/actions/runs/"+str(run),
              baseline=CONTROL,sdk=sdk,artifacts=packages,script=digest(WORK/"windows_kit.py"))
    dump(root/"plan.json",plan)
    shutil.copyfile(sdkfile,root/sdkfile.name)
    shutil.copyfile(WORK/"windows_kit.py",root/"volume.py")
    (root/"README.md").write_text(f"""# Windows StoreApi comparison for CSharpX {sdk['version']}

The exact Windows x64 SDK and hosted traces came from [CI {run}]({plan['url']}).
This internal test package is unsigned. Check its digest through a trusted
channel before running scripts. The candidate is `{sha}`. The 0.28 application
comes from `{CONTROL}`. Both use the candidate router, compiler and drivers.
Do not substitute a different SDK. The plan in the [original source](https://github.com/CSharpX/csharpx-lang/blob/{sha}/benchmarks/store-arrivals/paired.md)
describes the protocol and its limits.

## Offline evidence

Use Python 3.11+ in the extracted directory. The following command runs on
all three OS families. It hashes the Windows compiler without launching it,
replays the hosted A-B-B-A fixed-rate measurements at 400 and 1,200 writes/s,
checks maintenance, and recalculates 8-client and 32-client CRUD metrics and
SQL overlap from the underlying traces. A valid report can contain budget misses.

    python -IB volume.py verify

## Physical test

Use a dedicated Windows x64 machine on one boot with 64-bit Python, Clang 15+
and Visual Studio C++ Build Tools including the Windows SDK. Use Developer
PowerShell. Select a private local folder outside the kit on the target physical
disk. Keep short paths, both services on loopback and sufficient free space.
Make an independent record of the host, storage, firmware, cache and power
settings and tool versions. A drive letter cannot establish physical placement.

Use fresh child paths in place of the two examples. Keep the work folder,
including any partial report. Each trial creates a temporary database and uses
the same driver for initial measurement and immediate replay.

    python -IBu volume.py smoke D:\\volume-trials\\smoke
    python -IBu volume.py run D:\\volume-trials\\primary
    python -IB volume.py review D:\\volume-trials\\primary

Smoke covers two short fixed trials and one small mixed comparison. The full
run takes more than 48 minutes and performs 24 trials of 120 seconds, plus two
full mixed comparisons per period. Period 1 uses ABBA BAAB then ABBA.
Period 2 uses BAAB ABBA then BAAB. A is the pinned application and B is the
candidate. The fixed-rate protocol requires 32 clients, 64 slots and 4 workers.
The mixed pairs use 12 rounds at 8 then 32 clients, reversed in period 2.

Review accepts the saved folder on any supported host. Run and review return
0 for passing measured thresholds, 1 for a measured miss and 2 for invalid or
incomplete evidence. A drop invalidates the affected comparison. Never splice
runs. Retain the original results and investigate any failed budget. Keep
recovery, GC, publication and disk durability evidence separate.
""",encoding="utf8",newline="\n")
    dump(root/"checksums.json",{p.relative_to(root).as_posix():digest(p) for p in root.rglob("*") if p.is_file()})


def package(run,dest):
    name="windows-volume-"+str(run)
    with TemporaryDirectory(prefix="csxx-volume-") as d:
        root=Path(d)/"source"
        create(run,root)
        tmp=Path(d)/(name+".zip")
        with ZipFile(tmp,"x") as z:
            for p in sorted(root.rglob("*")):
                if not p.is_file():
                    continue
                info=ZipInfo(name+"/"+p.relative_to(root).as_posix(),date_time=(2000,1,1,0,0,0))
                info.create_system=3
                info.external_attr=0o100644<<16
                z.writestr(info,p.read_bytes(),compress_type=ZIP_STORED if p.suffix==".zip" else ZIP_DEFLATED)
        with ZipFile(tmp) as z:
            assert z.testzip() is None
            z.extractall(d)
        check=Path(d)/name
        cmd=[sys.executable,"-IBu","volume.py"]
        subprocess.run([*cmd,"verify"],cwd=check,check=True,timeout=120)
        if sys.platform!="win32":
            test=subprocess.run([*cmd,"smoke",Path(d)/"should-not-start"],cwd=check,capture_output=True,timeout=30)
            assert test.returncode==2 and b"Windows x64" in test.stderr and not (Path(d)/"should-not-start").exists()
        with (check/"hosted/store-paired-8.json").open("ab") as f:
            f.write(b" ")
        test=subprocess.run([*cmd,"verify"],cwd=check,capture_output=True,timeout=30)
        assert test.returncode==2 and b"Input files changed" in test.stderr
        dest.mkdir()
        shutil.copyfile(tmp,dest/tmp.name)
        print("Offline replay and failure checks passed",tmp.stat().st_size,digest(tmp))
        (dest/"SHA256SUMS").write_text(digest(tmp)+"  "+tmp.name+"\n",encoding="ascii")


if __name__=="__main__":
    package(int(sys.argv[1]),Path(sys.argv[2]))
