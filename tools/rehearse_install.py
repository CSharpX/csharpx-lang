"""Rehearse an offline install, upgrade, downgrade and removal in disposable profiles."""

import argparse
from dataclasses import dataclass
import os
from pathlib import Path
import shutil
import sys
from tempfile import TemporaryDirectory

import package_managers as packages
from package_pypi import build_wheel
from sdk_artifacts import EXE, SDK, clean_env, digest, host, require, unpack_editor, unpack_sdk, write_json
from verify_install import WINDOWS, run

INSTALLER = "install.ps1" if WINDOWS else "install.sh"
BINARY = "csxx" + EXE


@dataclass(frozen=True)
class Distribution:
    sdk: SDK
    script: Path
    wheel: Path
    vsix: Path

    def identity(self):
        return dict(**self.sdk.identity(), script_sha256=digest(self.script),
                    vsix_sha256=digest(self.vsix), wheel_sha256=digest(self.wheel))


def distribution(directory, work, render=False):
    directory = directory.resolve()
    archives = list(directory.glob(f"csharpx-sdk-*-{host()}.zip"))
    require(len(archives) == 1, f"Expected a single native SDK in {directory}")
    sdk = unpack_sdk(archives[0], work / "unpacked")
    key = next(k for k, triple in packages.TARGETS.items() if triple == host())
    vsix = directory / f"csharpx-{sdk.version.split('-')[0]}.vsix"
    unpack_editor(vsix, work / "editor", sdk.version)
    if render:
        packages.installers(work / "scripts")
        script = work / "scripts" / INSTALLER
        wheel = build_wheel(sdk.archive, key, work / "pip")
    else:
        script = directory / INSTALLER
        if not script.exists():
            script = directory / "installers" / INSTALLER
        wheel = directory / packages.wheel_name(key, sdk.version)
    require(packages.installer_pin(INSTALLER, script.read_text(encoding="utf-8"))[1] == sdk.version,
            "Installer and archive versions differ")
    require(wheel.is_file(), f"Missing host wheel: {wheel}")
    return Distribution(sdk, script, wheel, vsix)


def greeting(binary, work, env, version):
    require(run([binary, "--version"], work, env).strip() == f"csxx {version}",
            f"Unexpected version selected by {binary}")
    if not (work / "Hello").exists():
        run([binary, "new", "Hello"], work, env)
    require(run([binary, "run", "Hello", "--no-cache"], work, env) == "Hello, World!\n",
            "First run failed after switching SDKs")


def installers(old, new, work):
    home = work / "Test User"
    env = clean_env(home)
    env["SHELL"] = "/bin/zsh"
    root = home / ("CSharpX" if WINDOWS else ".csharpx")
    profile = home / ".zshrc"
    before = "# do not discard user settings\n"
    profile.write_text(before, encoding="utf-8")
    assets = work / "assets"
    assets.mkdir()
    with (assets / "SHA256SUMS").open("w", encoding="ascii", newline="\n") as out:
        for package in (old, new):
            archive = package.sdk.archive
            shutil.copy2(archive, assets / archive.name)
            out.write(f"{digest(archive)}  {archive.name}\n")

    def activate(package):
        version = package.sdk.version
        sdk = root / version
        expected = sdk / "bin" / BINARY
        if WINDOWS:
            # Simulate the PATH switch for a child only. No registry writes.
            run(["powershell.exe", "-NoProfile", "-NonInteractive", "-File", package.script,
                 "-NoModifyPath", "-AssetDir", assets], work, env)
            path = str(expected.parent) + os.pathsep + env["PATH"]
        else:
            run(["sh", package.script, "--asset-dir", assets], work, env)
            path = run(["sh", "-c", '. "$HOME/.zshrc"; printf %s "$PATH"'], work, env)
            require(profile.read_text(encoding="utf-8").count("# CSharpX SDK") == 1,
                    "Repeated installation changed the shell block count")
        chosen = shutil.which(BINARY, path=path)
        require(chosen and expected.samefile(chosen) and digest(expected) == digest(package.sdk.compiler),
                f"Profile selected the wrong {version} compiler")
        greeting(chosen, work, {**env, "PATH": path}, version)
        return sdk

    previous = activate(old)
    saved = previous / "examples/Hello/Program.csxx"
    saved.write_text("// user edit\n", encoding="utf-8")
    candidate = activate(new)
    require(saved.read_text(encoding="utf-8") == "// user edit\n", "Upgrade lost user edits")
    require(activate(old) == previous and saved.read_text(encoding="utf-8") == "// user edit\n",
            "Rollback lost user edits")
    # Only these scratch directories were installed by this process.
    shutil.rmtree(candidate)
    greeting(previous / "bin" / BINARY, work, env, old.sdk.version)
    if not WINDOWS:
        link = root / "bin" / BINARY
        require(link.is_symlink() and link.samefile(previous / "bin" / BINARY), "Wrong active symlink")
        link.unlink()
        link.parent.rmdir()
        settings, marker, block = profile.read_text(encoding="utf-8").partition("\n# CSharpX SDK\n")
        require(marker and block.count("\n") == 1 and ".csharpx/bin" in block, "Unexpected shell block")
        profile.write_text(settings, encoding="utf-8")
    shutil.rmtree(previous)
    require(not list(root.iterdir()) and profile.read_text(encoding="utf-8") == before
            and (work / "Hello/Program.csxx").is_file(), "Removal left files or changed the project")
    print("Verified native installation, profile selection, rollback and removal.", flush=True)


def wheels(old, new, work):
    env = clean_env(work / "home")
    for var in ("PYTHONHOME", "PYTHONPATH", "VIRTUAL_ENV"):
        env.pop(var, None)
    venv = work / "venv"
    run([sys.executable, "-I", "-m", "venv", venv], work, env)
    scripts = venv / ("Scripts" if WINDOWS else "bin")
    python = scripts / ("python" + EXE)
    launcher = scripts / BINARY
    pip = [python, "-I", "-m", "pip", "--isolated", "--disable-pip-version-check", "--no-cache-dir"]
    for package in (old, new, old):
        run([*pip, "install", "--no-index", "--no-deps", "--upgrade", package.wheel], work, env)
        location = run([python, "-I", "-c",
                        "import csharpx; print(csharpx.bundled_sdk_root())"], work, env)
        compiler = Path(location.strip()) / "bin" / BINARY
        require(compiler.resolve().is_relative_to(venv.resolve())
                and digest(compiler) == digest(package.sdk.compiler), "Unexpected wheel compiler")
        greeting(launcher, work, env, package.sdk.version)
    run([*pip, "uninstall", "-y", "csharpx"], work, env)
    lookup = run([python, "-I", "-c",
                  "from importlib.util import find_spec; print(find_spec('csharpx'))"], work, env)
    require(lookup.strip() == "None" and not launcher.exists() and not compiler.exists(),
            "Wheel removal left a module, entry point or compiler")
    print("Verified offline wheel installation, upgrade, downgrade and removal.", flush=True)


def editors(old, new, work, code):
    env = clean_env(work / "home")
    for key in list(env):
        if key.startswith(("VSCODE_", "ELECTRON_")):
            del env[key]
    user = work / "user"
    extensions = work / "extensions"
    command = [code, "--user-data-dir", user, "--extensions-dir", extensions, "--disable-telemetry",
               "--disable-updates"]

    def installed():
        return run([*command, "--list-extensions", "--show-versions"], work, env).lower().splitlines()

    require(not installed(), "Expected an empty extension profile")
    extension = "csharpx.csharpx"
    for package in (old, new, old):
        run([*command, "--install-extension", package.vsix, "--force"], work, env)
        require(installed() == [extension + "@" + package.sdk.version.split("-")[0]],
                f"Unexpected VS Code extension selection: {installed()}")
    run([*command, "--uninstall-extension", extension], work, env)
    require(not installed(), "VS Code did not remove the extension from the test profile")
    print("Verified VS Code VSIX installation, upgrade, downgrade and removal.", flush=True)


def rehearse(args):
    require(not args.output.exists(), "Use a new installation report path")
    with TemporaryDirectory(prefix="cx-dist-") as folder:
        root = Path(folder).resolve()
        old = distribution(args.previous, root / "a")
        new = distribution(args.candidate, root / "b", args.render)
        require(new.sdk.version == packages.version() and old.sdk.version != new.sdk.version,
                "Expected a previous release and the checked-out candidate")
        require(new.script.read_bytes() == packages.candidate_installers()[INSTALLER],
                "Installer differs from the checked-out candidate")
        installers(old, new, root / "native")
        wheels(old, new, root / "wheel")
        if args.code:
            editors(old, new, root / "vscode", args.code)
        if args.stage_wheel:
            args.stage_wheel.mkdir(parents=True, exist_ok=True)
            with new.wheel.open("rb") as source, (args.stage_wheel / new.wheel.name).open("xb") as dest:
                shutil.copyfileobj(source, dest)
        write_json(args.output, dict(schema=1, host=host(), previous=old.identity(),
                                    candidate=new.identity(), native=True, pip=True,
                                    vscode=bool(args.code), removed=True, verified=True))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path, help="Trusted previous SDK, VSIX, host installer and wheel")
    parser.add_argument("candidate", type=Path, help="Trusted current SDK, VSIX, host installer and wheel")
    parser.add_argument("--render", action="store_true", help="Generate the candidate installer and wheel")
    parser.add_argument("--stage-wheel", type=Path, help="Keep the exact tested wheel in this directory")
    parser.add_argument("--code", help="Also test the VS Code CLI in a disposable profile")
    parser.add_argument("--output", required=True, type=Path)
    rehearse(parser.parse_args())
