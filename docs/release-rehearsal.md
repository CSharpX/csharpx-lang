# Rehearsing a beta release

The development build is `0.42.0-beta.1`. The [pinned comparison
release](../tests/sdk/baseline.json) is `0.37.0-beta.1`. A build, a passing
CI job and a public release have different evidence. These tools do not
publish anything. Leave the public download links and installer pins on
the last published release until the new downloads have been verified.

## Host checks

Run from a matching checkout, using Python 3.9 or newer, Rust, Clang, Node.js,
OpenSSL 3, SQLite and PostgreSQL server tools. Set `PGBIN` if necessary.
Use trusted builds only. Use fresh output paths and keep the logs from
unsuccessful runs. The commands below use a POSIX shell. In Git Bash on
Windows select the native `python` interpreter.

```sh
cargo build --locked
python3 -B tools/test_release.py
python3 -B tools/package_sdk.py --build target/candidate
python3 -B editors/vscode/build_vsix.py
cp target/sdk/csharpx-0.42.0.vsix target/candidate/
python3 -B tools/verify_sdk.py target/candidate/csharpx-sdk-*.zip
python3 -B tools/fetch_baseline.py target/baseline --installation
python3 -B tools/verify_upgrade.py target/baseline/csharpx-sdk-*.zip target/candidate/csharpx-sdk-*.zip \
  --previous-editor target/baseline/*.vsix --editor target/candidate/*.vsix \
  --rollback --output target/upgrade.json
python3 -B tools/verify_bundles.py target/candidate/csharpx-sdk-*.zip \
  target/baseline/csharpx-sdk-*.zip --output target/bundles.json
python3 -B tools/rehearse_install.py target/baseline target/candidate \
  --render --stage-wheel target/candidate --code code --output target/install.json
```

The [upgrade test](../tools/verify_upgrade.py) builds unchanged reference
projects and locked dependencies with both compilers. It compares the
[CLI and C contract](../tests/sdk/contract.json), then runs each packaged
language server with each compiler. The [rollback test](../tools/verify_backend_rollback.py)
checks acknowledged SQLite writes and committed PostgreSQL orders after
restarting the old application. It repeats with clean, warm and disabled
caches. See [migration guidance](stability.md).

The separate [source bundle test](../tools/verify_bundles.py) builds a
library with each producer, removes the original project and consumes its
embedded sources with the new SDK. It changes the application symbols
in place and checks the output in Debug and Release, on first use, on
repeat and with caching disabled. Pass additional previous SDK ZIPs after
the baseline to include them. This tests the preview bundle reader.
It makes no guarantee about linking bitcode without source.

For a reproducibility check build the same source snapshot in two
different directories on the same host with the same toolchain, flags and
locked dependencies. Use `tools/package_sdk.py --build` in both trees.
Compare the SHA-256 digests of the unsigned ZIPs, wheels, source
distribution, routing package, VSIX and rendered installers. The compiler
cache key normalizes the three SDK path mappings and retains custom flags.
Keep both digest lists if any file differs. A local byte comparison
does not authenticate a publisher or cover another toolchain.

The [installation test](../tools/rehearse_install.py) runs the previous
version, the candidate and the previous version again. It checks the selected
compiler, preserved project and SDK edits, offline wheel installation in a
temporary virtual environment, and removal. Unix tests use a temporary home
and profile. Windows uses `-NoModifyPath` and a child process PATH. With
`--code code`, the VS Code CLI installs, upgrades, downgrades and removes
the VSIX in private data and extension directories. Omit this option on
headless workers and keep at least one genuine CLI installation report.
Omit both `--render` and `--stage-wheel` to test a directory containing
the finished host installer, wheel, SDK ZIP and VSIX.

## Native runs

Run on Ubuntu 24.04 x64, Windows x64, macOS Intel and macOS Apple Silicon.
Use a native interpreter and exactly one matching ZIP per host directory.

```sh
python3 -u -B tools/qualify_sdk.py target/candidate/csharpx-sdk-*.zip \
  --out target/native --seconds 1800 --orders-seconds 8
```

Keep the whole output tree. The [native checks](soak.md) verify HTTP
transfers, partial uploads and overload recovery. Tasks and StoreApi each
need 1,800 seconds per GC mode. Run the following additional
[OrdersApi test](backend-stability.md#ordersapi-endurance) on a dedicated
Ubuntu x64 host using the identical Linux ZIP and checkout.

```sh
python3 -u -B tools/qualify_sdk.py target/candidate/csharpx-sdk-*.zip \
  --only orders --orders-seconds 86400 --out target/native-orders-linux
```

Short runs and results from other hosts can exercise the harness. Only the
full Linux trial counts toward the endurance requirement. Check the SQL
audit, restart and resource data before accepting any result.

## Staging and authentication

Collect the four tested SDK ZIPs and four tested wheels, the common VSIX
and the matching `CSharpX.Routing` package in `target/downloads`. CI produces
this set. To build the routing package locally use
`target/release/csxx pack examples/CSharpX.Routing --version 0.42.0-beta.1 --output target/downloads`.

```sh
python3 -B tools/prepare_release.py target/downloads target/release-assets
python3 -B tools/verify_packages.py --assets target/release-assets
```

Staging checks host binaries and compares every file in the tested wheels to
a build from the corresponding SDK. It preserves the original wheel bytes.
The resulting directory has 15 downloads and `SHA256SUMS`. Have the release
owner sign the exact manifest bytes with the publisher's existing signing
process. Add the detached `SHA256SUMS.sig` without changing the manifest.
The [verifier](../tools/verify_publisher.py) uses OpenSSL's
`dgst -sha256 -verify` format. This authenticates a distribution manifest.
Platform-specific code signing, notarization and registry publication are
separate operations.

Set `PUBLISHER_PEM` to an independently obtained public key outside the
download directory and `PUBLISHER_PEM_SHA256` to its trusted SHA-256 digest.
The digest covers the PEM file bytes including line endings. Keep private
keys out of the checkout, release job and downloads. A locally generated
test key cannot establish publisher identity.

```sh
python3 -B tools/verify_publisher.py target/release-assets \
  --public-key "$PUBLISHER_PEM" --key-sha256 "$PUBLISHER_PEM_SHA256" \
  --output target/authenticated.json
```

After publication, `--public` downloads the 17 expected files over HTTPS
and compares the Homebrew tap formula to the authenticated one. This check
compares bytes without executing downloaded code. It does not check the
state of the public PyPI or WinGet indexes.

## Release decision

Collect each native output directory as `target/evidence/native-HOST`, the
extra Linux endurance directory as `target/evidence/native-orders-linux`,
and each host's comparison and installer reports as
`target/evidence/upgrade-HOST.json` and `target/evidence/install-HOST.json`.
Keep the [first-use worksheet](first-use-trials.md) private. Use one cohort
of five independent participants on the same published build and site.

```sh
python3 -B tools/check_release.py target/release-assets \
  --native target/evidence/native-* --upgrade target/evidence/upgrade-*.json \
  --install target/evidence/install-*.json \
  --public-key "$PUBLISHER_PEM" --key-sha256 "$PUBLISHER_PEM_SHA256" --public \
  --trials target/private/first-use.json --output target/decision.json
```

For a partial rehearsal omit unavailable groups of arguments. A missing,
failed or short requirement leaves `qualified` false and the default exit
code nonzero. Use a fresh JSON path outside the asset directory on each run.
The [checker](../tools/check_release.py) binds reports to SDK and editor bytes,
checks the runner and driver digests, recomputes budgets from the measurements
and records missing evidence. The private participant notes stay out of the
summary. Keep the source revision, build logs and reports with each release.

CI uses `--ci-seconds 10`, `120` or `1800` to require the selected native
workload on all four hosts, eight or more order waves per host, and all
host installation and upgrade checks. This option changes only the CI exit
criterion. A green CI result can still have `qualified: false`. The
[roadmap](roadmap.md#release-decision) also requires release-owner review,
resolution of blocking issues and the later 1.0 candidate observation period.
