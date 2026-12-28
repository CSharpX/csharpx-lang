"""Offline recheck and physical-volume collection for the Windows StoreApi comparison."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from zipfile import ZipFile

HERE=Path(__file__).resolve().parent
A=HERE/"baseline"
B=HERE/"candidate"
PROJECT=Path("examples/StoreApi")
BENCH=B/"benchmarks"


def require(value, reason):
    if not value:
        raise ValueError(reason)


def read(path):
    return json.loads(path.read_bytes())


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def inventory():
    data={}
    for path in HERE.rglob("*"):
        require(not path.is_symlink(),"Unexpected symbolic link")
        if path.is_file() and path!=HERE/"checksums.json":
            data[path.relative_to(HERE).as_posix()]=digest(path)
    require(data==read(HERE/"checksums.json"),"Input files changed, absent or unexpected")
    return read(HERE/"plan.json")


def hosted(compiler,plan):
    import store_arrivals as arrivals
    import store_commit_overlap as overlap
    import store_crud_gate as gate
    import store_paired_arrivals as paired
    root=HERE/"hosted"
    paths=[root/f"store-paired-{n}.json" for n in (8,32)]
    verdict=gate.evaluate(paths,A,compiler)
    require(verdict==read(root/"store-crud-verdict.json") and
            overlap.evaluate(paths,A,compiler)==read(root/"store-commit-overlap.json"),
            "Hosted verdict differs from original traces")
    require(verdict["identity"]["compiler_sha256"]==plan["sdk"]["compiler_sha256"]
            and verdict["identity"]["compiler"]=="csxx "+plan["sdk"]["version"]
            and verdict["max_regression_percent"]==10 and not verdict["windows_volume_required"],
            "Wrong hosted reference")
    table=[]
    for rate,seconds in ((400,30),(1200,15)):
        for arm,rep in [("baseline",1),("candidate",1),("candidate",2),("baseline",2)]:
            name=f"{arm}-{rep}-{rate}.json"
            report=read(root/name)
            arrivals.verify(report,(A if arm=="baseline" else B)/PROJECT,compiler)
            paired.check_writer_order(report["rows"])
            require(report["settings"]==dict(rate=rate,seconds=seconds,backlog=rate,slots=64,clients=32,
                        workers=4,sqlite_tail=True,passive_checkpoint=False) and
                    all(report[k]==verdict["identity"][k] for k in gate.SHARED),"Changed fixed-arrival plan")
            table.append((name,report["summary"]["completed"],report["summary"]["dropped"]))
    maintenance=read(root/"maintenance-400.json")
    arrivals.verify(maintenance,B/PROJECT,compiler,require_checkpoint=True)
    require(maintenance["settings"]==dict(rate=400,seconds=11,backlog=400,slots=64,clients=32,
                workers=4,sqlite_tail=True,passive_checkpoint=True) and maintenance["complete"],
            "Maintenance check was incomplete")
    print("Hosted comparison",plan["run"],"recomputed.",sum(x[1] for x in table),"completed,",
            sum(x[2] for x in table),"dropped, excluding the maintenance check.")
    for row in verdict["reports"]:
        for m in row["metrics"]:
            if not m["passed"]:
                print("Over budget",row["clients"],m["group"],m["metric"],round(m["change_percent"],2),"%")
    print("Hosted results cannot qualify a physical volume.")


def commands(out,compiler,smoke):
    import store_paired_arrivals as paired
    from store_crud_gate import PLAN
    args=["--compiler",compiler,"--workers",4,"--database-dir",out/"data","--sqlite-tail"]
    for period in (1,) if smoke else (1,2):
        for name,arm,rate in list(paired.plan(period))[:2 if smoke else None]:
            options=[*args,"--project",(A if arm=="A" else B)/PROJECT,"--clients",32,"--slots",64,
                     "--rate",rate,"--backlog",rate,"--seconds",2 if smoke else 120]
            if not smoke:
                options.append("--allow-drops")
            yield out/f"fixed-{period}"/name,"store_arrivals.py",options
        for clients in (8,) if smoke else ((8,32) if period==1 else (32,8)):
            slots,records=PLAN[clients]
            yield out/f"mixed-{period}"/f"paired-{clients}.json","store_compare.py",[
                *args,"--baseline",A,"--clients",clients,"--slots",slots,"--records",64 if smoke else records,
                "--rounds",2 if smoke else 12,"--sqlite-samples",2]


def collect(out,compiler,smoke):
    out.mkdir()
    (out/"data").mkdir()
    for path,script,args in commands(out,compiler,smoke):
        path.parent.mkdir(exist_ok=True)
        print(path.relative_to(out),flush=True)
        command=[sys.executable,"-B",BENCH/script,*map(str,args)]
        for action in ("--output","--verify"):
            subprocess.run([*command,action,path],cwd=B,check=True,timeout=780)
    require(not list((out/"data").iterdir()),"A temporary database was left behind")


def review(out,compiler,original=False):
    import store_crud_gate as gate
    import store_commit_overlap as overlap
    import store_paired_arrivals as paired
    placement=out/"data" if original else None
    files=[p for p,_,_ in commands(out,compiler,False)]
    require(all(p.is_file() and not p.is_symlink() for p in files),"Missing full trials")
    require(len({digest(p) for p in files})==len(files)==28,"Duplicate input")
    periods=[out/f"fixed-{i}" for i in (1,2)]
    fixed=paired.evaluate(periods,A/PROJECT,B/PROJECT,compiler,placement)
    require(fixed["period_counts"]==[12,12] and fixed["max_regression_percent"]==10,
            "Both complete periods are required")
    crud=[]
    timeline={out/row["name"].replace("P1/","fixed-1/").replace("P2/","fixed-2/"):
              (row["start_ns"],row["end_ns"]) for row in fixed["trials"]}
    for i in (1,2):
        paths=[out/f"mixed-{i}"/f"paired-{c}.json" for c in (8,32)]
        result=gate.evaluate(paths,A,compiler,placement,windows_volume=True)
        require(result["max_regression_percent"]==10 and result["windows_volume_required"] and
                all(fixed["identity"][k]==result["identity"][k] for k in gate.SHARED),
                "Mixed and fixed reports must use identical inputs and placement")
        for path,row in zip(paths,result["reports"],strict=True):
            timeline[path]=(row["start_ns"],row["end_ns"])
        crud.append(dict(result=result,overlap=overlap.evaluate(paths,A,compiler)))
    last=-1
    for path in files:
        start,end=timeline[path]
        require(last<start<end,"Reports overlap or were collected in the wrong order")
        last=end
    return dict(scope="Windows numerical thresholds only. Physical disk identity needs independent confirmation.",
                source=digest(HERE/"plan.json"),fixed=fixed,crud=crud,
                thresholds_met=fixed["passed"] and all(v["result"]["passed"] for v in crud))


def main():
    cli=argparse.ArgumentParser(description=__doc__)
    cli.add_argument("action",choices=["verify","smoke","run","review"])
    cli.add_argument("work",type=Path,nargs="?")
    args=cli.parse_args()
    require(sys.version_info>=(3,11),"Use Python 3.11 or newer")
    require((args.work is None)==(args.action=="verify"),"Only verify takes no work path")
    result=inventory()
    sys.path.insert(0,str(BENCH))
    sdk=result["sdk"]
    name=sdk["file"]
    require(name==f"csharpx-sdk-{sdk['version']}-x86_64-pc-windows-msvc.zip" and Path(name).name==name and
            digest(HERE/name)==sdk["sha256"],"Wrong Windows SDK")
    run=args.action in ("smoke","run")
    if run:
        require(sys.platform=="win32" and platform.machine().lower() in ("amd64","x86_64") and
                sys.maxsize>2**32, "Collection requires native 64-bit Windows x64")
        require(not args.work.exists() and args.work.parent.is_dir(),"Use a new path under an existing private folder")
        require(not args.work.resolve().is_relative_to(HERE) and
                re.fullmatch(r"[A-Za-z]:",args.work.resolve().drive),"Use an external path with a local drive letter")
    with TemporaryDirectory(prefix="cx-vol-") as temp:
        with ZipFile(HERE/name) as z:
            folder=Path(name).stem
            internal=folder+"/bin/csxx.exe"
            compiler=Path(temp)/folder/"bin/csxx.exe"
            if run:
                z.extractall(temp)
            else:
                z.extract(internal,temp)
        require(digest(compiler)==sdk["compiler_sha256"],"Wrong compiler")
        hosted(compiler,result)
        if args.action=="verify":
            print("CI inputs verified. No compiler was launched.")
            return 0
        out=args.work.resolve()
        if run:
            ready=subprocess.check_output([compiler,"--version"],text=True,timeout=30,cwd=temp).strip()
            require(ready=="csxx "+sdk["version"],"Wrong compiler version")
            collect(out,compiler,args.action=="smoke")
            require(inventory()==result and digest(compiler)==sdk["compiler_sha256"],"Inputs changed during collection")
            if args.action=="smoke":
                print("Smoke only. No physical-volume verdict.")
                return 0
        verdict=review(out,compiler,run)
        path=out/"verdict.json"
        if run:
            with path.open("x",encoding="utf-8") as f:
                json.dump(verdict,f,indent=2,allow_nan=False,sort_keys=True)
        elif path.exists():
            require(read(path)==verdict,"Saved verdict changed")
        print("Thresholds met:",verdict["thresholds_met"])
        print("Check actual disk assignment, recovery, and durability independently.")
        return int(not verdict["thresholds_met"])


if __name__=="__main__":
    try:
        status=main()
    except Exception as e:
        print(type(e).__name__,str(e),file=sys.stderr)
        status=2
    raise SystemExit(status)
