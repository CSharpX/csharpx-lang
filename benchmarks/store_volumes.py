"""Compare database locations in fresh directories with a single StoreApi executable."""
import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import tempfile
from threading import Thread, Event
from time import sleep

import backend_soak as backend
import store_arrivals as fixed
import store_compare as paired


def monitor(stop, samples):
    start = backend.trace_clock()
    while not stop.is_set():
        sleep(0.01)
        end = backend.trace_clock()
        samples.append((start, end - start))
        start = end


def inserts(exe, root, seconds):
    cfg = dict(clients=32, slots=64, workers=4, backlog=400, rate=400, seconds=seconds,
               sqlite_tail=True, passive_checkpoint=False)
    result = dict(settings=cfg)
    config = argparse.Namespace(**cfg, process_reuse_bytes=None, deadline_seconds=180)
    bodies = [fixed.payload(i) for i in range(400 * seconds)]
    db = root / "fixed.db"
    trace = backend.SqliteTrace()
    with backend.serve(exe, db, 33 + len(bodies), config, "normal", result, trace=trace) as (_, port):
        rows, seed, epoch = fixed.traffic(port, cfg, bodies)
        summary = fixed.summarize(rows, cfg)
        assert not summary["dropped"] and not summary["faults"]
        with closing(backend.Session(port)) as probe:
            probe.send("GET", "/health", {200: backend.HEALTH}, last=True)
    audit = fixed.audit(db, 32, rows)
    result.update(rows=rows, seed_ns=seed, epoch_ns=epoch, summary=summary, trace=trace.report, sqlite=audit,
                  overlap=fixed.overlap(trace.report, seed, epoch, rows, audit["rows"]))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--order", choices=("forward", "reverse"), required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    roots = {"user": Path(tempfile.gettempdir()).resolve(), "job": Path(os.environ["RUNNER_TEMP"]).resolve()}
    if not args.smoke:
        assert roots["user"].drive.lower() != roots["job"].drive.lower()
    plan = ["user", "job", "job", "user"]
    if args.order == "reverse":
        plan = ["job", "user", "user", "job"]
    if args.smoke:
        plan = plan[:1]
    arguments = ["--gc", "normal", "--seconds", "60", "--deadline-seconds", "240", "--sqlite-tail",
                 "--max-wal-mib", "32", "--output", str(args.out / "unused.json")]
    options = backend.parse_args(arguments + (["--smoke"] if args.smoke else []))
    with tempfile.TemporaryDirectory() as folder:
        exe, build = paired.build(args.compiler.resolve(), paired.ROOT, Path(folder))
        for index, name in enumerate(plan):
            record = dict(drive=roots[name].drive, build=build, compiler_sha256=paired.digest(args.compiler),
                          harness_sha256=paired.digest(Path(__file__)), paced={})
            print(index, name, record["drive"], flush=True)
            with tempfile.TemporaryDirectory(dir=roots[name]) as location:
                base = Path(location)
                gaps = []
                stop = Event()
                observer = Thread(target=monitor, args=(stop, gaps))
                observer.start()
                try:
                    backend.run(options, exe, "normal", record["paced"], backend.Progress(None), db_root=base)
                    record["fixed"] = inserts(exe, base, 2 if args.smoke else 20)
                finally:
                    stop.set()
                    observer.join()
            assert paired.digest(exe) == build["binary_sha256"]
            record["poll_gaps_ns"] = gaps
            with (args.out / f"{index}-{name}.json").open("x", encoding="utf-8") as stream:
                json.dump(record, stream, allow_nan=False)
            print("Successful writes", record["paced"]["load"]["writes"]["requests"],
                  record["fixed"]["summary"]["completed"], flush=True)


if __name__ == "__main__":
    main()
