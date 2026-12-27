"""Prepare and verify a version-only commit on a separate RC rehearsal branch."""

import argparse
import re
import subprocess

from package_managers import pep440_version, version
from qualify_sdk import checkout
from sdk_artifacts import ROOT, require

FILES = ("Cargo.toml", "Cargo.lock", "editors/vscode/package.json",
         "packaging/pypi/pyproject.toml", "packaging/pypi/csharpx/__init__.py")


def branch(rc):
    require(re.fullmatch(r"1\.0\.0-rc\.[1-9][0-9]*", rc), "Expected a 1.0.0-rc.N rehearsal")
    return f"ci/rehearse-{rc}"


def render(inputs, rc):
    """Change the six version fields. Preserve all other bytes, including line endings."""
    branch(rc)
    base = re.search(rb'^version = "([0-9]+\.[0-9]+\.[0-9]+-beta\.[0-9]+)"$', inputs[FILES[0]], re.M)
    require(base, "Expected a beta checkout as the rehearsal base")
    old = base[1].decode("ascii")
    before, after = pep440_version(old), pep440_version(rc)
    outputs = dict(inputs)

    def replace(path, key, previous, new):
        token = f'{key}"{previous}"'.encode()
        require(outputs[path].count(token) == 1, f"Missing or ambiguous {previous} in {path}")
        outputs[path] = outputs[path].replace(token, f'{key}"{new}"'.encode())

    for path in FILES[:2]:
        replace(path, 'name = "csxx"\nversion = ', old, rc)
    replace(FILES[2], '"version": ', old.split("-")[0], rc.split("-")[0])
    replace(FILES[3], "version = ", before, after)
    replace(FILES[4], "__version__ = ", before, after)
    replace(FILES[4], "SDK_VERSION = ", old, rc)
    return old, outputs


def git(*argv):
    return subprocess.check_output(["git", "-C", ROOT, *argv], timeout=20)


def prepare(rc):
    name = branch(rc)
    require(git("branch", "--show-current").decode().strip() == name and checkout()["dirty"] is False,
            f"Start on a clean {name} branch")
    previous, files = render({p: (ROOT / p).read_bytes() for p in FILES}, rc)
    for path, contents in files.items():
        (ROOT / path).write_bytes(contents)
    print(f"Prepared {previous} -> {rc} on {name}. Review and commit only the five version files.")


def verify():
    """Prove that the exact candidate commit differs from its single parent only by version."""
    rc = version()
    name = branch(rc)
    require(checkout()["dirty"] is False, "Expected a clean RC rehearsal checkout")
    parents = git("log", "-1", "--format=%P").decode().split()
    require(len(parents) == 1, "Fetch the rehearsal commit and its single parent")
    parent = parents[0]
    changed = git("diff", "--no-renames", "--name-only", parent, "HEAD").decode().splitlines()
    require(set(changed) == set(FILES) and not git("diff", "--summary", "--no-renames", parent, "HEAD"),
            "Rehearsal may only edit the five version files")
    previous, expected = render({p: git("show", f"{parent}:{p}") for p in FILES}, rc)
    for path, contents in expected.items():
        require(git("show", f"HEAD:{path}") == contents, f"Unexpected non-version changes in {path}")
    return dict(branch=name, base_revision=parent, base_version=previous)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prepare", metavar="1.0.0-rc.N", help="Edit the five files on the matching branch")
    options = parser.parse_args()
    if options.prepare:
        prepare(options.prepare)
    else:
        print(verify())
