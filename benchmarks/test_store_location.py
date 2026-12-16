"""Run all three native write workloads in an isolated data directory."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from unittest.mock import patch

import backend_soak as paced
import store_arrivals as scheduled
import store_compare as pairs


def exercise(compiler, work):
    storage = work / "existing data"
    storage.mkdir()
    sentinels = {name: b"unrelated" for name in ("normal-False.db", "notes.db", "0-baseline.db")}
    for name, data in sentinels.items():
        (storage / name).write_bytes(data)

    serve = paced.serve
    seen = set()

    @contextmanager
    def check_placement(exe, db, *args, service_work=None, **kwargs):
        assert db.parent.parent == storage and db.parent.is_dir()
        assert service_work and not service_work.is_relative_to(storage)
        assert not exe.is_relative_to(storage)
        seen.add(db.name)
        with serve(exe, db, *args, service_work=service_work, **kwargs) as service:
            yield service
        assert db.is_file()
        assert all(path.name.startswith(db.name) or path.suffix == ".db" for path in db.parent.iterdir())

    def trial(module, options, expected_code=0):
        path = work / (module.__name__ + ".json")
        argv = [module.__file__, "--compiler", str(compiler), "--database-dir", str(storage),
                "--sqlite-tail", "--output", str(path), *options]
        seen.clear()
        with patch.object(sys, "argv", argv), patch.object(paced, "serve", check_placement):
            code = module.main() or 0
        assert seen and code == expected_code
        assert {f.name: f.read_bytes() for f in storage.iterdir()} == sentinels
        data = json.loads(path.read_bytes())
        assert data["database_location"] == paced.database_location(storage)
        assert "existing data" not in path.read_text(encoding="utf-8")
        return data

    # Reject a deliberately impossible budget only after both restart audits.
    result = trial(paced, ["--smoke", "--max-write-p999-ms", "0.000001"], expected_code=1)
    assert result["failure"]["category"] == "latency" and not result["verified"]
    assert [r["mode"] for r in result["runs"]] == ["normal", "stress"]
    assert all(r["sqlite"]["integrity"] == "ok" and r["restart"]["drained_requests"] == 2
               for r in result["runs"])
    arrivals = trial(scheduled, ["--rate", "64", "--seconds", "2", "--clients", "4", "--backlog", "128"])
    assert arrivals["verified"] and arrivals["summary"]["completed"] == 128
    comparison = trial(pairs, ["--baseline", str(pairs.ROOT), "--clients", "4", "--records", "16",
                               "--rounds", "2", "--sqlite-samples", "2"])
    # Reports can be replayed offline, even when the original location is gone.
    storage.rename(work / "moved")
    scheduled.verify(arrivals, pairs.ROOT / "examples/StoreApi", compiler)
    pairs.verify(comparison, pairs.ROOT, compiler)
    assert not storage.exists()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    args = parser.parse_args()
    # A hosted runner can put the job directory on a different volume.
    with TemporaryDirectory(prefix="CSharpX placement ", dir=os.getenv("RUNNER_TEMP")) as temp:
        exercise(args.compiler.resolve(strict=True), Path(temp).resolve())
    print("Verified database isolation, write budget failure, cleanup and offline replay.")
