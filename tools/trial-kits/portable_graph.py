"""Rebuild the two recorded upgrade graphs and exercise mixed producer/consumer versions."""
import argparse
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory

from sdk_artifacts import clean_env, digest, host, require, unpack_sdk, write_json
from verify_upgrade import EXAMPLES, IGNORE, run, sources, verify_lock


def build_graph(sdk, path, env, sep):
    path.mkdir()
    for name in EXAMPLES:
        shutil.copytree(sdk.root / "examples" / name, path / name, ignore=IGNORE)
    core = "packages/Core.1.0.0.csxxpkg"
    bridge = "packages/Bridge.1.0.0.csxxpkg"
    csxx = sdk.compiler
    for name in ("Core", "Bridge"):
        run(path, env, csxx, "new", "--lib", name)
        if name == "Bridge":
            run(path, env, csxx, "add", core, "--project", name)
            (path / "Bridge/Library.csxx").write_bytes(
                b"public static class Bridge { public static int Answer() => CoreLibrary.Add(40, 2); }" + sep)
        run(path, env, csxx, "pack", name, "--version", "1.0.0", "--output", "packages")
    run(path, env, csxx, "new", "Consumer")
    run(path, env, csxx, "add", bridge, "--project", "Consumer")
    (path / "Consumer/Program.csxx").write_bytes(
        b"System.Console.WriteLine(Bridge.Answer());" + sep + b"return args.Length;" + sep)
    run(path, env, csxx, "restore", "Consumer")
    return sources(path)


def check_delta(lf, crlf):
    old = sources(lf)
    new = sources(crlf)
    bridge = "packages/Bridge.1.0.0.csxxpkg"
    changed = {p for p in old if old[p] != new[p]}
    require(len(old) == 32 and old.keys() == new.keys(), "Different upgrade source inventory")
    require(changed == {"Bridge/Library.csxx", "Consumer/Program.csxx", "Consumer/Consumer.csxxproj",
                        "Consumer/csxx.lock", bridge}, "Unexpected changed paths")
    for p in sorted(changed):
        before, after = (lf / p).read_bytes(), (crlf / p).read_bytes()
        if p.endswith(".csxx"):
            require(after == before.replace(b"\n", b"\r\n"), "Unexpected source difference")
        elif p == bridge:
            require(before.count(b"\\n") == 1 and after == before.replace(b"\\n", b"\\r\\n"),
                    "Unexpected package payload change")
        else:
            require(before.count(old[bridge].encode()) == 1 and
                    after == before.replace(old[bridge].encode(), new[bridge].encode()),
                    "Unexpected pin difference in " + p)
    return sorted(changed)


def check_consumer(sdk, env, path, inputs, alternate, expected):
    name = "packages/Bridge.1.0.0.csxxpkg"
    shutil.copytree(inputs, path, ignore=IGNORE)
    lock = verify_lock(sdk, path, env)
    require(lock == expected["Consumer/csxx.lock"] and sources(path) == expected, "Lock drift")
    other = (alternate / name).read_bytes()
    (path / name).write_bytes(other)
    # A valid pinned copy is sufficient for an offline restore. The changed
    # external file must never be used in place of that cached copy.
    cache = path / "Consumer/obj/packages" / expected[name]
    archive = cache / "archive.csxxpkg"
    library = cache / "Library.csxx"
    run(path, env, sdk.compiler, "restore", "Consumer", "--locked")
    require(digest(archive) == expected[name] and digest(library) == expected["Bridge/Library.csxx"]
            and digest(path / "Consumer/csxx.lock") == lock and (path / name).read_bytes() == other,
            "Warm restore substituted changed contents")
    archive.write_bytes(other)
    denied = run(path, env, sdk.compiler, "restore", "Consumer", "--locked", status=1)
    require("SHA-256" in denied.stderr and digest(path / "Consumer/csxx.lock") == lock, "Bad cached archive")
    shutil.copyfile(inputs / name, archive)
    shutil.copyfile(alternate / "Bridge/Library.csxx", library)
    denied = run(path, env, sdk.compiler, "restore", "Consumer", "--locked", status=1)
    require("modified package source" in denied.stderr and digest(path / "Consumer/csxx.lock") == lock,
            "Bad cached library")
    cache.rename(path.parent / (path.name + "-quarantine"))
    denied = run(path, env, sdk.compiler, "restore", "Consumer", "--locked", status=1)
    require("SHA-256" in denied.stderr and digest(path / "Consumer/csxx.lock") == lock
            and not cache.exists() and (path / name).read_bytes() == other,
            "Mismatched package was silently replaced")
    shutil.copyfile(inputs / name, path / name)
    run(path, env, sdk.compiler, "restore", "Consumer", "--locked")
    result = run(path, env, sdk.compiler, "run", "Consumer", "--release", "--no-cache",
                 "--", "first", "second", status=2)
    require(result.stdout == "42\n" and sources(path) == expected, "Recovery failed")
    require(digest(archive) == expected[name] and digest(library) == expected["Bridge/Library.csxx"],
            "Restored bytes changed")
    return dict(consumer=sdk.version, lock_sha256=lock, rejected=5, warm_pins_intact=True,
                output=42, exit_code=2)


def main(args):
    require(not args.out.exists(), "Use a fresh path for the report")
    with TemporaryDirectory(prefix="cx-graph-") as d:
        tmp = Path(d).resolve()
        sdks = [unpack_sdk(p.resolve(), tmp / f"s{i}") for i,p in enumerate(args.sdk)]
        require([s.version for s in sdks] == ["0.37.0-beta.1", "0.42.0-beta.1", "1.0.0-rc.4"], "Wrong versions")
        report = dict(schema=1, driver=digest(Path(__file__)), host=host(), sdks=[s.identity() for s in sdks],
                      graphs={}, changed=[], tests=[], verified=False)
        for i, sdk in enumerate(sdks):
            paths = [tmp / f"seed-{i}-{key}" for key in ("lf", "crlf")]
            for key, path, sep in zip(("lf", "crlf"), paths, (b"\n", b"\r\n")):
                observed = build_graph(sdk, path, clean_env(tmp / (path.name + "-env")), sep)
                require(report["graphs"].setdefault(key, observed) == observed, "Producer changed locked inputs")
                print(sdk.version, key, observed["Consumer/csxx.lock"], flush=True)
            report["changed"] = check_delta(*paths)
            for j, target in enumerate(sdks):
                for index, key in enumerate(("lf", "crlf")):
                    label = f"trial-{i}-{j}-{key}"
                    row = check_consumer(target, clean_env(tmp / (label + "-env")), tmp / label,
                                         paths[index], paths[1-index], report["graphs"][key])
                    report["tests"].append(dict(producer=sdk.version, style=key, **row))
        report["verified"] = True
        print(len(report["tests"]), "locked restores and recoveries",
              sum(r["rejected"] for r in report["tests"]), "negative probes", flush=True)
        write_json(args.out, report)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("sdk", nargs=3, type=Path)
    ap.add_argument("--out", type=Path, required=True)
    main(ap.parse_args())
