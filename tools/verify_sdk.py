"""Smoke-test the host SDK directly from the ZIP created by package_sdk.py."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import zlib
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from package_sdk import verify_proof_assets
from verify_apps import verify_apps
from verify_capacity_api import verify_capacity_api
from verify_concurrent_api import verify_concurrent_api
from verify_store_api import verify_store_api, verify_native_client
from verify_inventory_api import verify_inventory_api, verify_inventory_client
from verify_connections import exercise as verify_connections

SDK_DIR = Path(__file__).resolve().parents[1] / "target" / "sdk"


def verify_output_paths(root, consumer, run):
    for action in ("build", "publish"):
        folder = f"custom {action} ●◆"
        args = (action, str(consumer), "--release", "--output", folder)
        report = json.loads(run(*args, "--json"))
        printed = run(*args, "--print-path").removesuffix("\n")
        path = Path(printed)
        if (not path.is_absolute() or report["executable"] != printed
                or not path.parent.samefile(root / folder)
                or (action == "publish" and Path(report["output"]) != path.parent)):
            raise SystemExit(f"Unexpected {action} output paths {report!r} and {printed!r}")
        result = subprocess.run([path], cwd=consumer, capture_output=True,
                                encoding="utf-8", check=True, timeout=30)
        if result.stdout != "Hello, World!\n":
            raise SystemExit(f"Unexpected {action} output {result!r}")
    print("Verified absolute build and publish paths from relative output directories.")


def verify_batch_totals(consumer, run):
    project = "examples/BatchTotals"
    run("run", project, "--release", expected="1,595.50 kg, 1 rejected\n")
    program = Path(run("build", project, "--release", "--print-path").rstrip("\n"))
    batch = consumer / "Station readings.jsonl"
    lines = ['{"Station":"north","Grams":1000000}', 'null', 'bad',
             '{"Station":null,"Grams":1}', '{"Station":" ","Grams":2}',
             '{"Station":"❄","Grams":1000}']
    batch.write_text("\n".join(lines * 64) + "\n", encoding="utf-8")
    for path, status, out, err in [
        (batch.name, 0, "64,064.00 kg, 256 rejected\n", ""),
        ("NoSuchFile.jsonl", 2, "", "Could not read the batch.\n"),
    ]:
        result = subprocess.run([program, path], cwd=consumer, capture_output=True,
                                env=dict(os.environ, CSXX_WORKERS="1", CSXX_GC_STRESS="1"),
                                timeout=40, encoding="utf-8")
        if (result.returncode, result.stdout, result.stderr) != (status, out, err):
            raise SystemExit(f"Unexpected BatchTotals result {result!r}")


def verify_parcel_desk(root, consumer, run):
    project = "examples/ParcelDesk"
    build = ("build", project, "--release")
    reported = json.loads(run(*build, "--json"))
    path = run(*build, "--print-path").removesuffix("\n")
    name = "ParcelDesk.exe" if os.name == "nt" else "ParcelDesk"
    expected = root / project / "bin" / "Release" / name
    if (reported != {"schema": 1, "profile": "Release", "executable": path}
            or not Path(path).is_absolute() or not expected.samefile(path)):
        raise SystemExit(f"Unexpected build report {reported!r} for {expected}")

    def launch(*args, code=0, stdout="", stderr=""):
        result = subprocess.run(
            [path, *args], cwd=consumer, env=dict(os.environ, CSXX_GC_STRESS="1"),
            capture_output=True, encoding="utf-8", timeout=30,
        )
        if (result.returncode, result.stdout, result.stderr) != (code, stdout, stderr):
            raise SystemExit(f"Unexpected ParcelDesk result {result!r}")

    launch(stdout="1 bike\n2 van\n3 depot\n4 review\n")
    data = [None, {}, {"Id": 1, "Grams": 1, "ShipTo": None}]
    for weight, zone in ((500, "local"), (501, "local"), (20000, "remote"), (20001, "remote")):
        data.append({"Id": 13, "Grams": weight, "ShipTo": {"Zone": zone}})
    manifest = consumer / "New parcels.json"
    manifest.write_text(json.dumps(data), encoding="utf-8")
    launch(manifest.name, stdout="1 review\n2 review\n3 review\n4 bike\n5 van\n6 depot\n7 review\n")
    manifest.write_text('[{"Id":', encoding="utf-8")
    launch(manifest.name, code=2, stderr="Invalid parcel manifest.\n")


def verify_stock_ledger(run):
    project = "examples/StockLedger"
    opening = "West opened with 12 on hand and 0 reserved.\n"
    run("run", project, "--release",
        expected=opening + "West M8 has 9 on hand, 6 reserved, 3 available.\n"
                           "East M8 has 8 on hand, 0 reserved, 8 available.\n")
    run("run", project, "--release", "--", "--summary", "5",
        expected=opening + "SKU M8    On hand   17 Reserved    7 Available   10\n")
    run("run", project, "--release", "--", "--summary", "8",
        expected="Reservation declined.\n" + opening + "SKU M8    On hand   17 Reserved    2 Available   15\n")
    run("run", project, "--release", "--", "--json", "5",
        expected='{"Sku":"M8","Accepted":true,"OnHand":17,"Reserved":7,"Available":10}\n')
    rows = json.loads(run("symbols", project))
    records = {(s["name"], s["kind"], s.get("readonly", False)) for s in rows
               if not s["owner"] and s.get("record")}
    properties = {(s["name"], s["type"], s.get("setter")) for s in rows
                  if s["owner"] == "Totals" and s["kind"] == "property"}
    expected = {("StockKey", "class", False), ("Position", "class", False),
                ("Totals", "struct", True), ("StockSnapshot", "struct", True)}
    if not expected <= records or properties != {("OnHand", "long", "init"), ("Reserved", "long", "init")}:
        raise SystemExit("Unexpected StockLedger record declarations in compiler symbol table")


def verify_payments(root, run):
    project = "examples/Payments"
    expected = (
        "Paid 12, fee 1\nWallet balance = 37 credits\n"
        "Declined 40: Insufficient balance\nWallet balance = 37 credits\n"
        "Paid 5, fee 1\nWallet balance = 31 credits\nCollected = 17\n"
    )
    run("run", project, expected=expected)
    run("run", project, "--release", expected=expected)
    run("test", project, expected="PASS PaymentTests.TestSuccess\nPASS PaymentTests.TestDeclined\n")
    rows = json.loads(run("symbols", project))
    symbols = {(s["owner"], s["name"]): s for s in rows}
    charge = symbols["PaymentMethod", "Charge"]
    source = Path(charge["file"])
    if not source.is_absolute() or not source.samefile(root / project / "Methods.csxx"):
        raise SystemExit(f"PaymentMethod.Charge points outside the extracted SDK: {source}")
    if not (symbols["", "PaymentMethod"]["abstract"]
            and symbols["", "Wallet"]["sealed"]
            and symbols["", "Wallet"]["interfaces"] == ["PaymentMethod"]
            and symbols["", "PaymentException"]["interfaces"] == ["Exception"]
            and symbols["PaymentMethod", "PaymentMethod"]["access"] == "protected"
            and symbols["PaymentMethod", "Balance"]["setter"] == "protected"
            and symbols["PaymentMethod", "Fee"]["dispatch"] == "abstract"
            and symbols["PaymentMethod", "Describe"]["dispatch"] == "virtual"
            and symbols["Wallet", "Fee"]["dispatch"] == "override"
            and symbols["Wallet", "Describe"]["dispatch"] == "override"
            and [p["type"] for p in charge["params"]] == ["int", "ref int", "out int"]):
        raise SystemExit("Unexpected Payments declarations in compiler symbol table")


def verify_documentation(root):
    # Check the extracted SDK before any commands can create missing paths.
    guides = [root / "README.md", root / "THIRD-PARTY-NOTICES.md", *(root / "docs").glob("*.md"),
              *(root / "examples").rglob("README.md")]
    for guide in guides:
        for link in re.findall(r"\]\(([^)\s]+)\)", guide.read_text(encoding="utf-8")):
            relative = link.split("#", 1)[0]
            if not relative or "://" in relative or relative.startswith("mailto:"):
                continue
            target = (guide.parent / relative).resolve()
            if not target.is_relative_to(root.resolve()) or not target.exists():
                raise SystemExit(f"{guide.relative_to(root)} links outside the SDK or to a missing file: {link}")


def verify_incremental(compiler, consumer):
    env = dict(os.environ, CSXX_BUILD_TRACE="1")
    for clean in (False, True):
        cmd = [compiler, "run", str(consumer)] + (["--no-cache"] if clean else [])
        result = subprocess.run(cmd, cwd=consumer.parent, env=env, capture_output=True,
                                encoding="utf-8", check=True, timeout=120)
        stages = [json.loads(line.removeprefix("csxx-trace ")) for line in result.stderr.splitlines()
                  if line.startswith("csxx-trace ")]
        status = "disabled" if clean else "hit"
        if (result.stdout != "Hello, World!\n"
                or not any(s["stage"] == "frontend" and s["status"] == status for s in stages)
                or (clean and any(s["status"] == "hit" for s in stages))):
            raise SystemExit(f"Unexpected SDK rebuild: {result!r}")


def verify_dispatch(root, run):
    project = "examples/VerifiedDispatch"
    program = Path(run("build", project, "--release", "--print-path").strip())
    if program.parent.resolve() != (root / project / "bin/Release").resolve():
        raise SystemExit(f"Unexpected VerifiedDispatch executable path {program}")
    result = subprocess.run([program], cwd=root, capture_output=True, timeout=30)
    if result.returncode != 42 or result.stdout or result.stderr:
        raise SystemExit(f"Expected a silent VerifiedDispatch exit with status 42, got {result!r}")


def verify(root):
    verify_proof_assets(lambda name: (root / name).read_bytes())
    verify_documentation(root)
    executable = "csxx.exe" if os.name == "nt" else "csxx"
    compiler = shutil.which(executable)
    if not compiler or not (root / "bin" / executable).samefile(compiler):
        raise SystemExit("PATH did not select the extracted compiler")
    if any(p.name in {"bin", "obj"} for p in (root / "examples").rglob("*")):
        raise SystemExit("SDK must contain source-only examples")

    def run(*args, expected=None, stdin=""):
        result = subprocess.run(
            [compiler, *args], cwd=root, input=stdin, stdout=subprocess.PIPE,
            encoding="utf-8", check=True, timeout=120,
        )
        if expected is not None and result.stdout != expected:
            raise SystemExit(f"{args!r}: expected {expected!r}, got {result.stdout!r}")
        return result.stdout

    print(run("doctor"), end="")
    # Build outside the installation so project discovery cannot see the checkout.
    consumer = root.parent / "Clean consumer"
    subprocess.run([compiler, "new", "console", "-o", consumer.name], cwd=root.parent, check=True, timeout=30)
    run("run", str(consumer), expected="Hello, World!\n")
    verify_incremental(compiler, consumer)
    verify_output_paths(root, consumer, run)
    greeting = "Hello, World!\n"
    run("run", "examples/Hello", expected=greeting)
    run("run", "examples/TorchMatmul", "--release", expected="matmul: 1024 x 1024\n")
    run("run", "examples/TorchTrain", "--release", expected="SGD: 24 steps, y = 2x - 1\n")
    run("run", "examples/TorchAttention", "--release",
        expected="Causal attention, 2 heads, forward and backward\n")
    run("run", "examples/TorchResident", "--release", expected="Transfers: 0 bytes up, 0 bytes down\n")
    run("run", "examples/TorchViews", "--release", expected="Strided GQA, 0 device packs, 0 bytes down\n")
    run("gpu", "run", "examples/TorchViews", "--backend", "cpu", "--release",
        expected="Strided GQA, 0 device packs, 1088 bytes down\n")
    run("run", "examples/TorchDecode", "--release",
        expected="GQA decode 12/2 heads, 257 tokens, 0 bytes up, 0 bytes down\n")
    decode = "GQA decoder, 4 steps, final token 39\n"
    run("run", "examples/TorchTransformer", "--release", expected=decode)
    run("gpu", "run", "examples/TorchTransformer", "--backend", "cpu", "--release", expected=decode)
    mla = "MLA passed, 32 tokens, 3 chunks, 6400 cache bytes\n"
    experts = "MoE experts passed, 256 assignments, 32 experts, 64x128x64\n"
    vq = "VQ passed, 32 points, 32 codes, 64 features\n"
    run("run", "examples/TorchVq", "--release", expected=vq)
    run("gpu", "run", "examples/TorchVq", "--backend", "cpu", "--release", expected=vq)
    conv = "Conv1d passed, 32 positions, 64 input and 64 output channels\n"
    run("run", "examples/TorchConv", "--release", expected=conv)
    run("gpu", "run", "examples/TorchConv", "--backend", "cpu", "--release", expected=conv)
    pool = "Pool, adaptive average and unpool passed for 210 pixels\n"
    run("run", "examples/TorchPool", "--release", expected=pool)
    run("gpu", "run", "examples/TorchPool", "--backend", "cpu", "--release", expected=pool)
    activation = "ELU, Hardswish and Softplus passed for 1031 values and gradients\n"
    run("run", "examples/TorchActivation", "--release", expected=activation)
    run("gpu", "run", "examples/TorchActivation", "--backend", "cpu", "--release", expected=activation)
    channel = "BatchNorm train/eval, InstanceNorm and GroupNorm passed for 2466 inputs\n"
    run("run", "examples/TorchChannelNorm", "--release", expected=channel)
    run("gpu", "run", "examples/TorchChannelNorm", "--backend", "cpu", "--release", expected=channel)
    losses = "SmoothL1, BCEWithLogits and CTC passed at 64 and 65 labels\n"
    optimizer = "AdamW passed 8 steps and 2051 parameters\n"
    run("run", "examples/TorchOptimizer", "--release", expected=optimizer)
    run("gpu", "run", "examples/TorchOptimizer", "--backend", "cpu", "--release", expected=optimizer)
    run("run", "examples/TorchLosses", "--release", expected=losses)
    run("gpu", "run", "examples/TorchLosses", "--backend", "cpu", "--release", expected=losses)
    packed = "INT8 passed, 32x128 and 32x64, 2176 bytes at K=64\n"
    sampling = "Sampling passed, top-p 8x256, MTP 4x64x256, 2 drafts accepted\n"
    run("run", "examples/TorchSampling", "--release", expected=sampling)
    run("gpu", "run", "examples/TorchSampling", "--backend", "cpu", "--release", expected=sampling)
    tiles = run("run", "examples/TorchTiles", "--release")
    if len(tiles.splitlines()) != 34 or not tiles.endswith("Verified 33 tile examples across 49 outputs\n"):
        raise SystemExit("Incomplete TorchTiles run")
    run("gpu", "run", "examples/TorchTiles", "--backend", "cpu", "--release", expected=tiles)
    run("run", "examples/TorchInt8", "--release", expected=packed)
    run("gpu", "run", "examples/TorchInt8", "--backend", "cpu", "--release", expected=packed)
    run("run", "examples/TorchMla", "--release", expected=mla)
    run("run", "examples/TorchExperts", "--release", expected=experts)
    run("gpu", "run", "examples/TorchMla", "--backend", "cpu", "--release", expected=mla)
    run("gpu", "run", "examples/TorchExperts", "--backend", "cpu", "--release", expected=experts)
    routing = "MoE routing passed, 32 rows, 32 and 256 experts, top 8\n"
    run("run", "examples/TorchRouting", "--release", expected=routing)
    run("gpu", "run", "examples/TorchRouting", "--backend", "cpu", "--release", expected=routing)
    run("gpu", "run", "examples/TorchDecode", "--backend", "cpu", "--release",
        expected="GQA decode 12/2 heads, 257 tokens, 532480 bytes up, 6144 bytes down\n")
    precision = "Float16 forward and backward passed\nBFloat16 forward and backward passed\n"
    run("run", "examples/TorchPrecision", "--release", expected=precision)
    run("gpu", "run", "examples/TorchPrecision", "--backend", "cpu", "--release", expected=precision)
    run("run", "examples/TorchDevice", "--release", expected="Backend CPU, device cpu, forward and backward passed\n")
    run("gpu", "run", "examples/TorchDevice", "--backend", "cpu", "--release",
        expected="Backend CPU reference, device cuda:0, forward and backward passed\n")
    run("gpu", "run", "examples/TorchResident", "--backend", "cpu", "--release",
        expected="Transfers: 3844 bytes up, 4 bytes down\n")
    for backend in ("nvidia", "ascend", "ascend-a2"):
        run("gpu", "check", "examples/TorchMatmul", "--backend", backend)
        run("gpu", "check", "examples/TorchTrain", "--backend", backend)
        run("gpu", "check", "examples/TorchAttention", "--backend", backend)
        run("gpu", "check", "examples/TorchDecode", "--backend", backend)
        run("gpu", "check", "examples/TorchTransformer", "--backend", backend)
        run("gpu", "check", "examples/TorchVq", "--backend", backend)
        run("gpu", "check", "examples/TorchConv", "--backend", backend)
        run("gpu", "check", "examples/TorchPool", "--backend", backend)
        run("gpu", "check", "examples/TorchActivation", "--backend", backend)
        run("gpu", "check", "examples/TorchChannelNorm", "--backend", backend)
        run("gpu", "check", "examples/TorchLosses", "--backend", backend)
        run("gpu", "check", "examples/TorchOptimizer", "--backend", backend)
        run("gpu", "check", "examples/TorchInt8", "--backend", backend)
        run("gpu", "check", "examples/TorchSampling", "--backend", backend)
        run("gpu", "check", "examples/TorchTiles", "--backend", backend, "--trace-launches")
        run("gpu", "check", "examples/TorchMla", "--backend", backend)
        run("gpu", "check", "examples/TorchExperts", "--backend", backend)
        run("gpu", "check", "examples/TorchRouting", "--backend", backend)
        run("gpu", "check", "examples/TorchResident", "--backend", backend)
        run("gpu", "check", "examples/TorchViews", "--backend", backend)
        run("gpu", "check", "examples/TorchDevice", "--backend", backend)
        run("gpu", "check", "examples/TorchPrecision", "--backend", backend)
        run("gpu", "check", "examples/GpuBlocks", "--backend", backend)
        run("gpu", "check", "examples/GpuTile", "--backend", backend)
        run("gpu", "check", "examples/GpuGroupedTiles", "--backend", backend)
        run("gpu", "check", "examples/GpuOptimizer", "--backend", backend)
        run("gpu", "check", "examples/GpuIpc", "--backend", backend)
        run("gpu", "check", "examples/GpuPoolIpc", "--backend", backend)
        run("gpu", "check", "examples/GpuSymbols", "--backend", backend)
        run("gpu", "check", "examples/GpuConditional", "--backend", backend)
        run("gpu", "check", "examples/GpuMatmul", "--backend", backend)
        run("gpu", "check", "examples/GpuPitch", "--backend", backend)
        run("gpu", "check", "examples/GpuStreams", "--backend", backend)
        run("gpu", "check", "examples/GpuPools", "--backend", backend)
        run("gpu", "check", "examples/GpuHost", "--backend", backend)
        run("gpu", "check", "examples/GpuDag", "--backend", backend)
        run("gpu", "check", "examples/GpuGraph", "--backend", backend)
        run("gpu", "check", "examples/GpuCapture", "--backend", backend)
        run("gpu", "check", "examples/GpuGraphMemory", "--backend", backend)
        run("gpu", "check", "examples/GpuDevices", "--backend", backend)
        run("gpu", "check", "examples/GpuScratch", "--backend", backend)
        run("gpu", "check", "examples/GpuDescriptors", "--backend", backend)
        run("gpu", "check", "examples/GpuManaged", "--backend", backend)
        run("gpu", "check", "examples/GpuMemory", "--backend", backend)
        run("gpu", "check", "examples/GpuVolume", "--backend", backend)
        run("gpu", "check", "examples/GpuArrays", "--backend", backend)
        run("gpu", "check", "examples/GpuTextures", "--backend", backend)
        run("gpu", "check", "examples/GpuLaunch", "--backend", backend)
        run("gpu", "check", "examples/GpuGridSync", "--backend", backend)
        run("gpu", "check", "examples/GpuGeneric", "--backend", backend)
        run("gpu", "check", "examples/GpuMixed", "--backend", backend,
            "--specialize", "Convert<System.Half,float>", "--specialize", "Convert<float,int>")
        run("gpu", "check", "examples/GpuPrecision", "--backend", backend)
        if backend != "ascend-a2":
            run("gpu", "check", "examples/GpuAtomics", "--backend", backend)
            run("gpu", "check", "examples/GpuCollectives", "--backend", backend)
    run("gpu", "run", "examples/GpuMixed", "--backend", "cpu", "--release",
        "--specialize", "Convert<System.Half,float>", "--specialize", "Convert<float,int>",
        expected="Mixed GPU templates passed\n")
    run("gpu", "run", "examples/GpuScratch", "--backend", "cpu", "--release",
        expected="Private arrays and helper aliases passed\n")
    run("gpu", "run", "examples/GpuDescriptors", "--backend", "cpu", "--release",
        expected="GPU descriptors and padded rows passed\n")
    run("gpu", "run", "examples/GpuManaged", "--backend", "cpu", "--release",
        expected="Managed prefetch and 524288 results passed\n")
    run("gpu", "run", "examples/GpuMemory", "--backend", "cpu", "--release",
        expected="Mapped kernel and three inferred copies passed\n")
    run("gpu", "run", "examples/GpuVolume", "--backend", "cpu", "--release",
        expected="3D offsets, slice strides and row guards passed\n")
    run("gpu", "run", "examples/GpuBlocks", "--backend", "cpu", "--release",
        expected="42 independent blocks and 84 padding elements passed\n")
    run("gpu", "run", "examples/GpuCapture", "--backend", "cpu", "--release",
        expected="Two streams, editable dependencies and three matrix replays passed\n")
    run("gpu", "run", "examples/GpuGraphMemory", "--backend", "cpu", "--release",
        expected="Graph allocations passed, 513 values and four replays\n")
    run("gpu", "run", "examples/GpuSymbols", "--backend", "cpu", "--release",
        expected="Device symbols passed 64 values and 5 launches\n")
    run("gpu", "run", "examples/GpuConditional", "--backend", "cpu", "--release",
        expected="Conditional graph passed 5 launches and 17 iterations\n")
    run("gpu", "run", "examples/GpuPoolIpc", "--backend", "cpu", "--release",
        expected="Pool IPC passed 2 processes, 2051 updates and 13 guards\n")
    run("gpu", "run", "examples/GpuIpc", "--backend", "cpu", "--release",
        expected="IPC passed 2 processes, 2051 updates and 13 guards\n")
    run("gpu", "run", "examples/GpuGroupedTiles", "--backend", "cpu", "--release",
        expected="Grouped tiles passed 5 rows, 2051 lanes and 10 guards\n")
    run("gpu", "run", "examples/GpuOptimizer", "--backend", "cpu", "--release",
        expected="Adam passed 5 updates, 3 outputs and 13 guards\n")
    run("gpu", "run", "examples/GpuDag", "--backend", "cpu", "--release",
        expected="Explicit graph, clone, updates and seven replays passed\n")
    run("gpu", "run", "examples/GpuGridSync", "--backend", "cpu", "--release",
        expected="Two cooperative launches with 37 lanes per block passed\n")
    run("gpu", "run", "examples/GpuLaunch", "--backend", "cpu", "--release",
        expected="Seven kernel parameters and 259 results passed\n")
    run("gpu", "run", "examples/GpuArrays", "--backend", "cpu", "--release",
        expected="RGBA arrays, mip levels, layered copies and row guards passed\n")
    run("gpu", "run", "examples/GpuTextures", "--backend", "cpu", "--release",
        expected="Surface, texture, linear fetch and mip filtering passed\n")
    run("gpu", "run", "examples/GpuDevices", "--backend", "cpu", "--release",
        expected="Device properties and 259 results passed\n")
    run("gpu", "run", "examples/GpuHost", "--backend", "cpu", "--release",
        expected="Host function ordering passed\n")
    run("gpu", "run", "examples/GpuPools", "--backend", "cpu", "--release",
        expected="Memory pool passed, 2 passes of 1025 values\n")
    run("gpu", "run", "examples/GpuMatmul", "--backend", "cpu", "--release",
        expected="Matmul 33x17 by 17x35, empty sum and guards passed\n")
    run("run", "examples/VerifiedArithmetic", "--release",
        expected="Requested 11, accepted 8, counted 8.\n")
    verify_dispatch(root, run)
    run("run", "examples/Primes", "--release", expected="78498\n")
    verify_stock_ledger(run)
    verify_parcel_desk(root, consumer, run)
    verify_batch_totals(consumer, run)
    run("run", "examples/RecordStress", "--release", "--", "4",
        expected="Verified 1024 orders, 32 keys, 1536 net units, 302592 cents.\n")
    run("run", "examples/InvoiceJournal", "--release",
        expected="2 invoices, 1 account, 1075 cents.\n")
    trial = root.parent / "Small trial.json"
    trial.write_text(json.dumps({
        "schema": 1, "complete": True, "verified": True,
        "settings": {"clients": 1, "seconds": 1, "rate": 2},
        "columns": ["due_ns", "release_ns", "issue_ns", "end_ns", "client", "result", "note_id"],
        "rows": [[0, 0, 0, 500000010, 0, "ok", 2],
                 [500000000, 500000000, 500000011, 500000020, 0, "ok", 3]],
    }), encoding="utf-8")
    audit = json.loads(run("run", "examples/ArrivalAudit", "--release", "--", str(trial)))
    if audit != {
        "Count": 2, "Rate": 2, "P99Ns": 500000010, "P999Ns": 500000010,
        "DispatchP99Ns": 11, "Peak": 1, "PeakNs": 500000000, "InFlightAtPeak": 1,
        "MaxReleaseGapNs": 500000000, "MaxIssueGapNs": 500000011, "MaxReplyGapNs": 10,
        "LongestCommitNs": 0, "CommitBatch": 0, "CommitEndNs": 0,
    }:
        raise SystemExit(f"Unexpected arrival audit {audit!r}")
    run("test", "examples/Measure/Geometry",
        expected="PASS Geometry.TestDistance\nPASS Geometry.TestOrigin\n")
    report = root / "distance \u2605.txt"
    run("run", "examples/Measure", "--", report.name, stdin="3\n4\n",
        expected="X coordinate: Y coordinate: Distance from origin: 5\n")
    if report.read_bytes() != b"Distance from origin: 5\n":
        raise SystemExit("Unexpected UTF-8 report contents")
    run("run", "examples/Native", expected="6\n")
    run("run", "examples/Memory", expected="42\n")
    run("run", "examples/RewardPoints", "--release", expected="Reward points = 92\n")
    run("run", "examples/RewardPoints", "--", "199", "-100", "2000", expected="Reward points = 42\n")
    if "; csxx.linq.array.sum" not in run("emit-ir", "examples/RewardPoints"):
        raise SystemExit("The SDK did not fuse the immediate reward points query")
    run("run", "examples/LeasedCopy", "--release", expected="Verified 131073 bytes with one pooled buffer\n")
    run("run", "examples/PacketEditor", "--release",
        expected="Frame 43580600017F80FEFF62\nPayload 00017F80FEFF\n")
    run("test", "examples/PacketEditor",
        expected="PASS Packet.TestRoundTrip\nPASS Packet.TestEmpty\n"
                 "PASS Packet.TestTooSmall\nPASS Packet.TestCorrupt\n")
    probe = "examples/AbiProbe"
    if "int64_t SignedValue(int32_t);" not in run("emit-header", probe).splitlines():
        raise SystemExit("AbiProbe header is missing the expected fixed-width signature")
    layout = json.loads(run("abi", probe, "--struct", "Packet"))
    if (layout["name"], layout["size"], layout["alignment"],
            [f["offset"] for f in layout["fields"]]) != ("Packet", 32, 8, [0, 4, 8, 16, 20, 24]):
        raise SystemExit(f"Unexpected Packet layout: {layout}")
    run("run", probe, "--release", "--", "--layout", expected="32 8 0 4 8 16 20 24\n")
    run("run", probe, expected="ABI calls passed\n")
    run("run", "examples/ByteViews", "--release", expected="63\n65\nTrue\n")
    run("run", "examples/ByteSearch", "--release", expected="Route bytes 18\nXXH32 3682637423\n")
    run("run", "examples/Utf8Fields", "--release",
        expected="Entries 5\nReceived 165\nShipped 25\nNet 140\n")
    run("test", "examples/Utf8Fields",
        expected="PASS Stock.TestSignedValuesAndWindowsLineEnding\nPASS Stock.TestRejectPartialRows\n")
    run("run", "examples/FrameInspector", "--release",
        expected="1920 x 1080\nIHDR CRC32 E8D3C143\nRGBA16 buffer 16588800 bytes\n")
    run("test", "examples/FrameInspector", expected="PASS Png.TestBigEndian\nPASS Png.TestCrc\n"
        "PASS Png.TestCorruptHeader\nPASS Png.TestTruncatedHeader\nPASS Png.TestSizeOverflow\n")
    run("run", "examples/Json", expected='{"project":"CSharpX","completed":2,"total":3}\n')
    run("run", "examples/Json", "--release", "--", "--report",
        stdin='{"project":"CSharpX","completed":2,"total":3}\n',
        expected="CSharpX completed 2 of 3 tasks.\n")
    run("run", "examples/Async", expected='{"first":12,"second":6,"total":18}\n')
    run("run", "examples/ResilientBatch", "--release",
        expected="Row 2: invalid integer\nRow 3: out of range\nAccepted 2, rejected 2, total 42\n")
    run("run", "examples/ResilientBatch", "--", "1", "2", "3", "4", "5", "6", "bad", "8", "9", "10", "11",
        expected="Row 7: invalid integer\nAccepted 10, rejected 1, total 59\n")
    run("run", "examples/FileHash", "--release", expected="300286872\n")
    payload = root / "binary ★.dat"
    raw = bytes(range(256)) * 257 + b"\x00\xff"
    payload.write_bytes(raw)
    run("run", "examples/FileHash", "--release", "--", payload.name,
        expected=f"{zlib.adler32(raw)}  {payload.name}\n")
    run("run", "examples/AsyncCopy", "--release", expected="Verified 131077 bytes in memory\n")
    leased = root / "pooled copy ★.bin"
    run("run", "examples/LeasedCopy", "--release", "--", payload.name, leased.name,
        expected=f"Verified {len(raw)} bytes with one pooled buffer\n")
    if leased.read_bytes() != raw:
        raise SystemExit("LeasedCopy changed binary data across a short final read")
    copied = root / "copy ★.bin"
    run("run", "examples/AsyncCopy", "--release", "--", payload.name, copied.name,
        expected=f"Copied {len(raw)} bytes\n")
    if copied.read_bytes() != raw:
        raise SystemExit("AsyncCopy changed the binary payload")
    run("run", "examples/BoundedQueue", "--release",
        expected="Processed 20 items, sum 210, capacity 4\n")
    run("run", "examples/WorkQueue", "--release",
        expected="Accepted 3, rejected 2, total 3000 cents\n")
    run("run", "examples/PairedRequests", "--release", expected="GET /first\nPOST /second\n")
    run("run", "examples/BatchReport", "--release",
        expected='{"files":2,"accepted":4,"rejected":2,"total":42}\n')
    readings = root / "sample ★.txt"
    readings.write_bytes(b"2147483647\r\n-1\nbad\r7")
    run("run", "examples/BatchReport", "--", *([readings.name] * 9),
        expected='{"files":9,"accepted":27,"rejected":9,"total":19327352877}\n')
    run("run", "examples/Continuations", "--release", expected="done 42\n")
    for flags in ([], ["--release"]):
        run("run", "examples/Analytics", *flags, expected="All requests: 155 ms\nSlow requests: 100 ms\n")
    run("run", "examples/Analytics", "--release", "--", "[1,40,39,50]",
        expected="All requests: 130 ms\nSlow requests: 90 ms\n")
    (root / "in.json").write_text("[1,2147483647]", encoding="utf-8")
    (root / "out.json").write_text("[-7,-8]", encoding="utf-8")
    run("run", "examples/Async", "--release", "--", "in.json", "out.json",
        expected='{"first":2147483648,"second":-15,"total":2147483633}\n')
    verify_payments(root, run)
    verify_apps(root, run)
    run("run", "examples/Channels", "--release", expected="Processed 1000 items, sum 500500\n")
    for visit in (1, 2):
        run("run", "examples/Sqlite", "--", "people ★.db", expected=f"sample = {visit}\n")
    run("build", "examples/OrdersApi", "--release")
    run("build", "examples/StoreApi", "--release")
    run("build", "examples/InventoryApi", "--release")
    run("build", "examples/InventoryClient", "--release")
    run("build", "examples/ConcurrentApi", "--release")
    run("build", "examples/CapacityApi", "--release")
    suffix = ".exe" if os.name == "nt" else ""
    run("build", "examples/NotesClient", "--release")
    service = root / "examples/StoreApi/bin/Release" / ("StoreApi" + suffix)
    inventory_service = root / "examples/InventoryApi/bin/Release" / ("InventoryApi" + suffix)
    verify_inventory_api(inventory_service, clients=64)
    verify_inventory_client(inventory_service,
                            root / "examples/InventoryClient/bin/Release" / ("InventoryClient" + suffix))
    verify_store_api(service)
    verify_native_client(service, root / "examples/NotesClient/bin/Release" / ("NotesClient" + suffix))
    print("Verified persistent sockets", verify_connections(service, 64, 3, 1, True))
    verify_capacity_api(root / "examples/CapacityApi/bin/Release" / ("CapacityApi" + suffix))
    verify_concurrent_api(root / "examples/ConcurrentApi/bin/Release" / ("ConcurrentApi" + suffix))
    run("run", "examples/Collections", expected="coffee = 2\ntea = 1\nTotal = 3\n")
    run("run", "examples/Collections", "--release", "--", "tea", "iced coffee", "tea", "milk",
        expected="tea = 2\niced coffee = 1\nmilk = 1\nTotal = 4\n")
    run("test", "examples/Collections", expected="PASS OrderTests.TestRemove\n"
        "PASS OrderTests.TestRestock\n")
    signatures = json.loads(run("symbols", "examples/Collections"))
    if sorted(len(s["params"]) for s in signatures if s["owner"] == "Report" and s["name"] == "Print") != [1, 2]:
        raise SystemExit("Missing Report.Print overloads")
    stock = "coffee = 5\n--- Stock ---\ncoffee = 8\nSame object: True\n"
    run("run", "examples/Objects", expected=stock)
    run("run", "examples/Objects", "--release", expected=stock)
    run("test", "examples/Objects/Store",
        expected="PASS Demo.Store.StoreTests.TestSharedReference\n"
                 "PASS Demo.Store.StoreTests.TestDescriptions\n")
    declarations = json.loads(run("symbols", "examples/Objects"))
    store = {(s["owner"], s["name"]): s for s in declarations if s["namespace"] == "Demo.Store"}
    if not (store["", "IDescription"]["kind"] == "interface"
            and store["IDescription", "Describe"]["instance"]
            and store["Counter", "Counter"]["kind"] == "constructor"
            and store["Counter", "Count"]["setter"] == "private"
            and store["Box", "Value"]["type"] == "T"):
        raise SystemExit("Missing object declarations in compiler symbol table")
    inventory = "tea = 3\ncoffee = 5\nTotal = 8\n"
    run("run", "examples/Catalog", expected=inventory)
    run("test", "examples/Catalog/Collections",
        expected="PASS Demo.Collections.Entries.TestCopy\n")
    run("pack", "examples/Catalog/Collections", "--version", "1.0.0")
    name = "Demo.Collections.1.0.0.csxxpkg"
    if (root / "examples/Catalog/Collections/bin/packages" / name).read_bytes() != (
            root / "examples/Packages" / name).read_bytes():
        raise SystemExit("Packaged sources do not match Catalog")
    run("new", "Consumer")
    run("add", "examples/Packages/" + name, "--project", "Consumer")
    (root / "Consumer/Program.csxx").write_bytes((root / "examples/Catalog/Program.csxx").read_bytes())
    (root / "Consumer/obj").rename(root / "before-restore")
    run("restore", "Consumer")
    run("run", "Consumer", "--release", expected=inventory)
    symbols = json.loads(run("symbols", "Consumer"))
    if not any(s["name"] == "Value" and s["owner"] == "Entry" and
               s["namespace"] == "Demo.Collections" for s in symbols):
        raise SystemExit("Missing package field in compiler symbol table")
    run("new", "--lib", "MathKit")
    run("test", "MathKit", expected="PASS MathKitLibrary.TestAdd\n")
    run("new", "Sample App")
    run("run", "Sample App", expected=greeting)
    run("add", "MathKit/MathKit.csxxproj", "--project", "Sample App")
    (root / "Sample App/Program.csxx").write_text(
        "System.Console.WriteLine(MathKitLibrary.Add(19, 23));\n", encoding="utf-8")
    run("run", "Sample App", expected="42\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", nargs="?", type=Path, help="Path to a host SDK ZIP")
    args = parser.parse_args()
    if args.archive:
        archive = args.archive.resolve()
    else:
        archives = sorted(SDK_DIR.glob("csharpx-sdk-*.zip"), key=lambda p: p.stat().st_mtime_ns)
        if not archives:
            raise SystemExit("Build the SDK or specify an archive")
        archive = archives[-1]
    with TemporaryDirectory(prefix="csxx-sdk-") as directory:
        with ZipFile(archive) as sdk:
            for entry in sdk.infolist():
                path = Path(sdk.extract(entry, directory))
                # Python's ZIP extractor omits the executable bit on Unix.
                if os.name != "nt" and not entry.is_dir():
                    path.chmod((entry.external_attr >> 16) & 0o777)
        root = Path(directory) / archive.stem
        home = Path(directory) / "Fresh user"
        home.mkdir()
        # Keep the system compiler, linker and Windows SDK environment. Do not
        # use a developer's CSharpX settings, native tool overrides or caches.
        for key in list(os.environ):
            if key.upper().startswith(("CSXX_", "CARGO_", "RUSTUP_", "DOTNET_", "NUGET_", "XDG_")):
                del os.environ[key]
        os.environ.update(HOME=str(home), USERPROFILE=str(home), LOCALAPPDATA=str(home), XDG_CACHE_HOME=str(home / ".cache"),
                          PATH=str(root / "bin") + os.pathsep + os.environ["PATH"])
        verify(root)
    print(f"Verified {archive.name}")


if __name__ == "__main__":
    main()
