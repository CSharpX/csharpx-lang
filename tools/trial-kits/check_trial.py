"""Check the exact trial inputs on native hosts. No release or endurance credit."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from zipfile import ZipFile

BASE = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
TREE = BASE / "target/snapshot"
WORK = TREE / "target/rc/work"
OUT = BASE / "target/result"
TRIAL = BASE / "target/trial"
BETA = "45d1456f642725d121cfaa7dc3960bbea1575f0f"
RC = "e9500726064d1f3e85f0f5e86b7f7b6d9411592d"
PINS = {
    "linux-beta": (52213945357, "main", BETA, "77b15170fbfce49da8ab5a16172722946d11e11ff875712d1364c020f8627ffb"),
    "linux-rc": (52205258719, "ci/rehearse-1.0.0-rc.4", RC, "afcf29b702110d5d921b7aa86d0f5e8491d43b42fd328211ea69dfdc40a9f1f9"),
    "windows": (52205120934, "main", BETA, "b54cdf1caef1632e15e8e866298378ce487d677d25a0bcd72a94a959be77c3b6"),
}


def check(condition, message):
    if not condition:
        raise ValueError(message)


def fetch(name):
    run, branch, commit, _ = PINS[name]
    for ref in (branch, "origin/" + branch):
        if subprocess.run(["git", "show-ref", "--verify", "--quiet", "refs/" +
                           ("heads/" if ref == branch else "remotes/") + ref]).returncode == 0:
            check(subprocess.check_output(["git", "rev-parse", ref], text=True).strip() == commit,
                  "The recorded branch moved")
            break
    else:
        raise ValueError("Missing source branch")
    if ref != branch:
        subprocess.run(["git", "branch", branch, commit], check=True)
    subprocess.run(["git", "worktree", "add", "--detach", TREE, commit], check=True)
    WORK.mkdir(parents=True)
    for script in ("windows_kit.py", "package_volume.py", "assemble_kit.py", "run_orders_kit.py"):
        shutil.copyfile(HERE / script, WORK / script)
    sys.path.insert(0, str(TREE / "tools"))
    import verify_ci as ci
    if name != "windows":
        ci.verify(run, 1800, 3600, TREE / "target/review", rehearsal=commit == RC)
        return
    folder = WORK.parent / "ci" / str(run)
    folder.mkdir(parents=True)
    meta = ci.api(f"runs/{run}")
    check(meta["head_sha"] == commit and meta["head_branch"] == branch and meta["event"] == "push"
          and meta["path"] == ".github/workflows/ci.yml" and meta["conclusion"] == "success",
          "Wrong Windows reference")
    found = ci.api(f"runs/{run}/artifacts?per_page=100")
    check(len(found["artifacts"]) == found["total_count"], "Incomplete artifact inventory")
    for label in ("native-windows-2025", "csharpx-windows-2025", "store-paired-windows",
                  "store-arrivals-windows-2025"):
        item, = [a for a in found["artifacts"] if a["name"] == label]
        origin = item["workflow_run"]
        check(origin["id"] == run and origin["head_sha"] == commit and not item["expired"]
              and origin["repository_id"] == origin["head_repository_id"] == meta["repository"]["id"],
              "Wrong artifact")
        ci.download(folder / label, item)
        (folder / (label + ".json")).write_bytes(json.dumps(item).encode())


def assemble(name):
    run, _, _, expected = PINS[name]
    check(not os.getenv("GH_TOKEN"), "Use the token only in the download step")
    env = dict(os.environ, PYTHONPATH=str(TREE / "tools"))
    if name == "windows":
        command = [WORK / "package_volume.py", str(run)]
    else:
        command = [WORK / "assemble_kit.py", TREE / "target/review"]
    subprocess.run([sys.executable, "-Bu", *command, TRIAL], env=env, cwd=TREE, check=True)
    archive, = TRIAL.glob("*.zip")
    with ZipFile(archive) as z:
        # Git packing can differ across hosts. orders.py checks the branch, commit,
        # clean working tree, input inventory, review, SDK and manifest separately.
        skip = {"source.bundle", "identity.json"} if name != "windows" else set()
        keys = {f.removeprefix(archive.stem + "/"): sha256(z.read(f)).hexdigest() for f in z.namelist()}
        check(all(f.startswith(archive.stem + "/") for f in z.namelist()) and
              len(keys) == len(z.namelist()), "Wrong archive paths")
        for key in skip:
            del keys[key]
        fingerprint = sha256(json.dumps(keys, sort_keys=True).encode()).hexdigest()
        print(name, len(keys), "fixed files", fingerprint, flush=True)
        check(fingerprint == expected, "Trial inputs differ from the reviewed kit")
        z.extractall(TRIAL)
    return TRIAL / archive.stem


def smoke(name):
    folder = assemble(name)
    command = [sys.executable, "-IBu", "volume.py" if name == "windows" else "orders.py"]
    data = OUT / "smoke"
    OUT.mkdir()
    subprocess.run([*command, "smoke", data], cwd=folder, check=True)
    # The abbreviated run must never get credit for a full physical or endurance trial.
    failed = subprocess.run([*command, "review", data], cwd=folder, capture_output=True, text=True)
    expected = "Missing full trials" if name == "windows" else "Short OrdersApi run"
    check(failed.returncode and expected in failed.stderr, "Expected the full review to reject smoke data")
    run, _, commit, fingerprint = PINS[name]
    record = dict(run=run, revision=commit, trial=name, inputs=fingerprint,
                  script=sha256((folder / command[-1]).read_bytes()).hexdigest(),
                  smoke=True, full_review_rejected=expected, qualified=False)
    (OUT / "smoke.json").write_bytes(json.dumps(record, sort_keys=True, indent=2).encode())
    print(record)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("action", choices=["fetch", "smoke"])
    p.add_argument("name", choices=PINS)
    opts = p.parse_args()
    (fetch if opts.action == "fetch" else smoke)(opts.name)
