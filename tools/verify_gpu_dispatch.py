"""Inspect launch compatibility and trace TorchTiles without importing a tensor library."""
import argparse
from collections import Counter
import json
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[1]
PROJECT = ROOT / "examples" / "TorchTiles"
TARGETS = ("cpu", "nvidia", "ascend", "ascend-a2", "ascend-a3")


def signature(entry):
    # Host wrappers differ for ACLNN. Compare source-level parameter order,
    # leaf widths, record offsets and memory effects before launcher lowering.
    fields = [(p["input"],p["field_path"],p["type"],p["raw_bytes"],p["record_offset"])
              for p in entry["parameters"]]
    effects = entry["effects"]
    return entry["source_count"],fields,effects["reads"],effects["writes"],effects["atomics"]


def inspect(compiler):
    plans = {}
    baseline = None
    for target in TARGETS:
        cmd = [PROJECT,"--backend",target]
        subprocess.run([compiler,"gpu","check",*cmd,"--trace-launches"],check=True,timeout=300)
        plan = json.loads(subprocess.check_output([compiler,"gpu","plan",*cmd],timeout=120))
        if set(plan["dispatch"]) != set(plan["launch_abi"]):
            raise SystemExit(f"{target}: incomplete dispatch metadata")
        current = {name:signature(entry) for name,entry in plan["launch_abi"].items()}
        if baseline is None:
            baseline = current
        for name in set(current) | set(baseline):
            if baseline.get(name) != current.get(name):
                raise SystemExit(f"{target}: source ABI or effects differ for {name}")
        tiles = {tile["name"]:tile for tile in plan["tiles"]}
        for name,tile in tiles.items():
            if tile.get("scratch_bytes",0) > plan["scratch_budget"]:
                raise SystemExit(f"{target}: {name} exceeds declared scratch budget")
        if tiles["RotaryInterleaved"]["layout"] != "interleaved" or (
                tiles["MlaPrepareInterleaved"]["layout"] != "content_then_interleaved"):
            raise SystemExit(f"{target}: wrong channel layout")
        if current["RowCrossEntropy"][2:4] != ([0,4],[1]):
            raise SystemExit(f"{target}: wrong target/score effects")
        for name in ("Route","ExpertBins","ExpertPack","ExpertMix","SampleTopP","VerifyDraft"):
            blocks = plan["block_plans"][name]
            if target.startswith("ascend-a") and plan["dispatch"][name] != "ascend-block-dma":
                raise SystemExit(f"{target}: {name} lost staged block distribution")
            if blocks["staging_bytes"] > plan["scratch_budget"]:
                raise SystemExit(f"{target}: {name} exceeds the staging budget")
            for mode, index in (("read",2),("write",3)):
                params = sorted(int(i) for i,s in blocks["spans"].items() if s["access"] == mode)
                if params != current[name][index]:
                    raise SystemExit(f"{target}: {name} {mode} spans disagree with effects")
            if target != TARGETS[0] and blocks != plans[TARGETS[0]]["block_plans"][name]:
                raise SystemExit(f"{target}: {name} block extents disagree with the CPU")
        plans[target] = plan
        print(f"{target}: {len(current)} entries, {len(tiles)} tiles, source layouts and effects checked",flush=True)
    if plans["ascend-a2"]["dispatch"] != plans["ascend-a3"]["dispatch"]:
        raise SystemExit("A2 and A3 no longer use the same dispatch table. Update the report columns.")
    return plans


def launches(compiler, target):
    proc = subprocess.run([compiler,"gpu","run",PROJECT,"--backend",target,"--trace-launches","--release"],
                          text=True,capture_output=True,timeout=600)
    if proc.returncode != 0:
        raise SystemExit(proc.stderr or f"{target}: exited with status {proc.returncode}")
    cases = {}
    pending = []
    for line in proc.stderr.splitlines():
        if line.startswith("CSXX_GPU_LAUNCH|"):
            _,name,status = line.split("|")
            if status != "0":
                raise SystemExit(f"{target}: {name} returned {status}")
            pending.append(name)
        elif line.startswith("CSXX_TILE_RESULT|"):
            _,key,label = line.split("|")
            case = cases.setdefault(int(key),{"outputs":[],"calls":[]})
            case["outputs"].append(label)
            case["calls"].extend(pending)
            pending = []
        elif line:
            print(line,flush=True)
    if pending or list(cases) != list(range(1,34)) or sum(len(c["outputs"]) for c in cases.values()) != 49:
        raise SystemExit(f"{target}: incomplete tile result markers")
    # Check critical fusions by observing actual host calls. Changing these
    # assertions requires reviewing the new graph and its numerical evidence.
    for case,expected in {8:["Matmul"],13:["RowCrossEntropy"],14:[],26:["Attention"],33:["BatchMatmul"]}.items():
        if cases[case]["calls"] != expected:
            raise SystemExit(f"{target}: unexpected calls in #{case} {cases[case]['calls']}")
    return cases


def describe(plans, cases, target):
    calls = [name for case in cases.values() for name in case["calls"]]
    for name,plan in plans.items():
        missing = set(calls)-plan["dispatch"].keys()
        if missing:
            raise SystemExit(f"{name}: missing bindings {missing}")
    aiv = plans["ascend-a2"]["dispatch"]
    serial = [i for i,case in cases.items() if any(aiv[k]=="ascend-serial" for k in case["calls"])]
    summary = (f"{target}: {len(calls)} submissions, {len(set(calls))} distinct entries, "
               f"{len(serial)} cases map to at least one serial A2/A3 entry")
    print(summary,flush=True)
    lines = [
        "# tile-rs 样例调用记录",
        "",
        f"由 `tools/verify_gpu_dispatch.py` 生成。实际运行目标为 `{target}`。",
        f"33 项样例共记录 {len(calls)} 次提交，涉及 {len(set(calls))} 个不同入口。",
        f"其余后端为 `gpu plan` 静态映射。共核对 {len(aiv)} 个公开入口的源参数布局及读写集。",
        "此表没有统计 DMA、宿主循环、命令完成时间或厂商库内部调度。",
        "同一项的多组对照结果都计入列出的调用。参考[公式和复现步骤](gpu-tile-rs.zh-CN.md)。",
        "",
        f"A2/A3 的计划中有 {len(serial)} 项涉及串行 AIV 入口，分别为 " +
        "、".join(f"#{n}" for n in serial) + "。" if serial else "33 项在 A2/A3 的静态计划中均未使用 `ascend-serial` 入口。",
        "其中 `ascend-block-dma` 以 block 为单位分配核心，各核心内部依次执行逻辑线程。",
        "这不表示所有输入尺寸、训练反向和未出现在表中的其他入口均已并行化。",
        "",
        "| 项 | 源码入口及次数 | NVIDIA | 昇腾 950 | 昇腾 A2/A3 |",
        "|---:|---|---|---|---|",
    ]
    for i,case in cases.items():
        names = Counter(case["calls"])
        calls = "、".join(f"`{name}`" + (f" × {n}" if n>1 else "") for name,n in names.items())
        paths = []
        for backend in ("nvidia","ascend","ascend-a2"):
            kinds = dict.fromkeys(plans[backend]["dispatch"][name] for name in names)
            paths.append("、".join(f"`{k}`" for k in kinds) or "无提交")
        lines.append(f"| {i} | {calls or '共享视图'} | " + " | ".join(paths) + " |")
    return "\n".join(lines)+"\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler",type=Path)
    parser.add_argument("--backend",choices=TARGETS,default="cpu",
                        help="Select the numerical execution target. Other targets are type-checked only.")
    output = parser.add_mutually_exclusive_group()
    output.add_argument("--write",type=Path,help="Write the observed launch counts and planned dispatch table.")
    output.add_argument("--check",type=Path,help="Check an existing table for changes.")
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    plans = inspect(compiler)
    cases = launches(compiler,args.backend)
    report = describe(plans,cases,args.backend)
    if args.write:
        args.write.write_text(report,encoding="utf-8")
    if args.check and report != args.check.read_text(encoding="utf-8"):
        raise SystemExit(f"Review the changed dispatch and regenerate {args.check} with --write")


if __name__ == "__main__":
    main()
