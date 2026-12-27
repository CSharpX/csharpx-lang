"""Replay trusted SDK source bundles with the current packaged compiler."""

import argparse
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory

from sdk_artifacts import clean_env, digest, host, require, unpack_sdk, write_json
from verify_upgrade import run


def replay(producer, consumer, root, profile):
    lib, app = root / "Lib", root / "App"
    lib.mkdir(parents=True)
    app.mkdir()
    (lib / "Lib.csxxproj").write_text("""<Project Sdk="CSharpX.Sdk">
<PropertyGroup><OutputType>Library</OutputType><DefineConstants>LIB_RELEASE</DefineConstants></PropertyGroup>
</Project>""", encoding="utf-8")
    (lib / "Value.csxx").write_text("""public static class Library {
    public static int Read() {
#if LIB_RELEASE && !APP_ONLY
        return 37;
#else
        return 38;
#endif
    }
}""", encoding="utf-8")
    flags = ["--release"] if profile == "Release" else []
    run(root, clean_env(root / "producer"), producer.compiler, "build", "Lib", "--emit-csxxlib", *flags)
    bundle = app / "Lib.csxxlib"
    shutil.copyfile(lib / "bin" / profile / bundle.name, bundle)
    raw = bundle.read_bytes()
    require(raw[:8] == b"CSXXLIB1", "Unexpected bundle header")
    length = int.from_bytes(raw[8:12], "little")
    meta = json.loads(raw[12:12 + length])
    require(meta["sdk_version"] == producer.version and meta["schema"] in (1, 2),
            "Unexpected bundle version")
    # The consumer must rely on the embedded sources and their own settings.
    shutil.rmtree(lib)
    (app / "Program.csxx").write_text("""using System;
#if LIB_RELEASE
#error leaked library symbol
#endif
Console.WriteLine(Library.Read());
#if APP_ONLY
Console.WriteLine(1);
#else
Console.WriteLine(0);
#endif""", encoding="utf-8")
    env = clean_env(root / "consumer")
    runs = []
    for symbols, marker in (("APP_ONLY", "1"), ("", "0")):
        (app / "App.csxxproj").write_text(f"""<Project Sdk="CSharpX.Sdk">
<PropertyGroup><OutputType>Exe</OutputType><DefineConstants>{symbols}</DefineConstants></PropertyGroup>
<ItemGroup><CsxxLibReference Include="Lib.csxxlib" /></ItemGroup></Project>""", encoding="utf-8")
        for mode in ("first", "repeat", "uncached"):
            options = ["--no-cache"] if mode == "uncached" else []
            result = run(root, env, consumer.compiler, "run", "App", *flags, *options)
            lines = result.stdout.splitlines()
            require(lines == ["37", marker],
                    f"{producer.version} {profile} {symbols} {mode} printed {lines!r}")
            runs.append(dict(mode=mode, consumer_symbols=symbols, output=lines))
    return dict(producer=producer.version, schema=meta["schema"], profile=profile,
                bundle_sha256=digest(bundle), runs=runs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("candidate", type=Path, help="SDK that consumes every bundle, including its own")
    parser.add_argument("previous", type=Path, nargs="+", help="Prior SDK ZIPs for this host")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    require(not args.output.exists(), "Use a new bundle report path")
    with TemporaryDirectory(prefix="cx-lib-") as folder:
        root = Path(folder).resolve()
        candidate = unpack_sdk(args.candidate, root / "current")
        sdks = [unpack_sdk(path, root / f"s{i}") for i, path in enumerate(args.previous)] + [candidate]
        require(len({sdk.version for sdk in sdks}) == len(sdks), "Specify distinct SDK releases")
        results = []
        for index, sdk in enumerate(sdks):
            for profile in ("Debug", "Release"):
                results.append(replay(sdk, candidate, root / f"r{index}" / profile, profile))
                print(f"{sdk.version} -> {candidate.version} {profile} passed", flush=True)
        write_json(args.output, dict(schema=1, host=host(), candidate=candidate.identity(),
                                     producers=[sdk.identity() for sdk in sdks], fixtures=results))


if __name__ == "__main__":
    main()
