"""Check one backend's TorchBatchBroadcast plan and optionally execute the same project."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys


PROJECT = Path(__file__).resolve().parents[1] / "examples" / "TorchBatchBroadcast"
ENGINES = {"cpu": "host-matmul", "nvidia": "cuda-simt-matmul", "ascend": "ascend-simt-matmul",
           "ascend-a2": "aclnnMatmul", "ascend-a3": "aclnnMatmul"}
DOUBLE_ENGINES = {"cpu": "host-loop", "nvidia": "cuda-simt", "ascend": "ascend-simt",
                  "ascend-a2": "ascend-block-dma", "ascend-a3": "ascend-block-dma"}
PRODUCTS = ["BroadcastMatmul", "BroadcastMatmulT", "BroadcastMatmulLeftT"]
SUCCESS = "Broadcast matmul passed (126 outputs, 150 gradients)"
FIELDS = "a b c m k n leftOuter leftInner rightOuter rightInner".split()
ARCH = re.compile(r"sm_([1-9][0-9]{1,2})[af]?")


def check_plan(plan, backend, arch):
    # A3 is an alias for the A2 code generation profile. Keep the user's
    # hardware selection and the observed profile separate in the report.
    if plan["backend"] != ("ascend-a2" if backend == "ascend-a3" else backend) or plan["cuda_arch"] != arch:
        raise SystemExit("Unexpected target profile or CUDA architecture")
    tiles = {t["name"]: t for t in plan["tiles"]}
    engines = {}
    for suffix, dtype, pointer in (("", "f32", "float*"), ("Half", "f16", "System.Half*"),
                                   ("BFloat", "bf16", "CSharpX.BFloat16*")):
        engine = ENGINES[backend]
        if backend == "nvidia" and suffix:
            if arch is None:
                engine = "cuda-arch-matmul"
            elif int(ARCH.fullmatch(arch)[1]) >= 80:
                engine = "cuda-mma-m16n8k16"
        engines[dtype] = engine
        for layout in ("", "T", "LeftT", "BothT"):
            name = "BroadcastMatmul" + layout + suffix
            tile = tiles[name]
            expected = {"operation": "broadcast_matmul", "dtype": dtype, "element_bytes": 2 if suffix else 4,
                        "shape_args_mkn": [3, 4, 5], "batch_shape_args": [[6, 7], [8, 9]],
                        "left_transposed": layout in ("LeftT", "BothT"), "right_transposed": layout in ("T", "BothT")}
            if plan["dispatch"][name] != engine or any(tile.get(k) != v for k, v in expected.items()):
                raise SystemExit(f"{name}: unexpected lowering, shape or layout")
            entry = plan["launch_abi"][name]
            effects = entry["effects"]
            if (entry["source_count"] != 10 or [p["type"] for p in entry["parameters"]] != [pointer]*3+["int"]*7
                    or [p["field_path"] for p in entry["parameters"]] != [[field] for field in FIELDS]
                    or effects["reads"] != [0, 1] or effects["writes"] != [2] or effects["atomics"]):
                raise SystemExit(f"{name}: unexpected parameters or memory effects")
    # FP64 uses one CSharpX kernel with transpose flags. A floating-point
    # matrix tile would silently narrow the accumulator to FP32.
    name = "BroadcastMatmulDouble"
    entry = plan["launch_abi"][name]
    effects = entry["effects"]
    fields = "a b c m k n outer inner shareA0 shareA1 shareB0 shareB1 ta tb".split()
    engines["f64"] = DOUBLE_ENGINES[backend]
    if (name in tiles or plan["dispatch"][name] != engines["f64"]
            or entry["software_fp64"] != backend.startswith("ascend") or entry["source_count"] != len(fields)
            or [p["type"] for p in entry["parameters"]] != ["double*"]*3+["int"]*5+["bool"]*6
            or [p["field_path"] for p in entry["parameters"]] != [[field] for field in fields]
            or effects["reads"] != [0, 1] or effects["writes"] != [2] or effects["atomics"]):
        raise SystemExit(f"{name}: unexpected engine, precision, parameters or memory effects")
    return engines


def check_trace(stdout, stderr):
    events = []
    storage = None
    for line in stderr.splitlines():
        if line in ("CSXX_PRODUCT_BEGIN", "CSXX_PRODUCT_END"):
            events.append(line)
        elif line.startswith("CSXX_GPU_LAUNCH|"):
            parts = line.split("|")
            if len(parts) != 3 or parts[2] != "0":
                raise SystemExit(f"Failed or malformed launch: {line}")
            events.append(parts[1])
        elif line.startswith("CSXX_MATMUL_OFFSETS|"):
            raise SystemExit(f"Unexpected per-matrix launches: {line}")
        elif line.startswith("CSXX_PRODUCT_STORAGE|"):
            parts = line.split("|")
            if storage is not None or len(parts) != 3 or not all(s.isdecimal() for s in parts[1:]):
                raise SystemExit(f"Malformed or duplicate storage measurement: {line}")
            storage = (int(parts[1]), int(parts[2]))
        elif line:
            print(line, file=sys.stderr)
    if stdout.strip() != SUCCESS:
        raise SystemExit(f"Missing numerical verification: {stdout.strip()}")
    for marker in ("CSXX_PRODUCT_BEGIN", "CSXX_PRODUCT_END"):
        if events.count(marker) != 1:
            raise SystemExit(f"Missing or duplicated {marker}")
    forward = events[events.index("CSXX_PRODUCT_BEGIN")+1:events.index("CSXX_PRODUCT_END")]
    products = [name for name in events if "Matmul" in name]
    if forward != PRODUCTS[:1] or products != PRODUCTS:
        raise SystemExit(f"Unexpected matrix trace: {events}")
    if storage is None or not 504 <= storage[0] <= 1044 or not 1 <= storage[1] <= 3:
        raise SystemExit(f"Unexpected forward storage or submission count: {storage}")
    return {"matrix_calls": products, "forward_live_bytes_delta": storage[0], "forward_scope_dispatches": storage[1]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--backend", required=True, choices=ENGINES)
    parser.add_argument("--cuda-arch")
    parser.add_argument("--check-only", action="store_true", help="Check the source and plan without building or running")
    args = parser.parse_args()
    target, arch = args.backend, args.cuda_arch
    if arch is not None and (target != "nvidia" or not ARCH.fullmatch(arch)):
        parser.error("--cuda-arch requires the nvidia backend and an sm_XX target")
    compiler = args.compiler.resolve()
    options = [PROJECT, "--backend", target]
    if arch:
        options.extend(["--cuda-arch", arch])

    def invoke(action):
        host = ["--trace-launches", "--release"] if action != "plan" else []
        result = subprocess.run([compiler, "gpu", action, *options, *host], capture_output=True, text=True, timeout=900)
        if result.returncode:
            raise SystemExit(f"{target} gpu {action} exited {result.returncode}\n{result.stderr or result.stdout}")
        if action != "run" and result.stderr:
            print(result.stderr, file=sys.stderr, end="")
        return result

    invoke("check")
    plan = json.loads(invoke("plan").stdout)
    report = {"compiler": subprocess.check_output([compiler, "--version"], text=True).strip(),
              "backend": target, "profile": plan["backend"], "cuda_arch": arch,
              "planned_engines": check_plan(plan, target, arch), "execution": "not-run"}
    if not args.check_only:
        result = invoke("run")
        report.update(check_trace(result.stdout, result.stderr))
        report["execution"] = "cpu-reference" if target == "cpu" else "vendor-backend"
        report["result"] = SUCCESS
    print(json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    main()
