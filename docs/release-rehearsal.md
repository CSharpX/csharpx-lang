# Rehearsing a release

Use the candidate version from the checkout and the [pinned comparison
release](../tests/sdk/baseline.json). A build, a passing
CI job and a public release have different evidence. These tools do not
publish anything. Leave the public download links and installer pins on
the last published release until the new downloads have been verified.

For the December rehearsals, start with the [0.42 and RC.4 results](quality-results.md)
or [review the recorded runs](#review-the-rc4-runs). Both builds are on hold.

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
version=$(target/release/csxx --version | cut -d ' ' -f2)
cp "target/sdk/csharpx-${version%%-*}.vsix" target/candidate/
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
caches. The report records frontend, object, runtime and link status in
each mode. Warm builds on every host must reuse the frontend and both
objects. The macOS and Linux runners must also reuse the linked output.
Windows always relinks and must explicitly report a disabled link cache.
Uncached builds must disable all four stages. See [incremental builds](incremental-builds.md)
and [migration guidance](stability.md).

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
On Windows the packaged MSVC build uses `/Brepro` to avoid wall-clock
timestamps and random debug identifiers. CI rebuilds in a new checkout
with a space in its path and compares the compiler, SDK ZIP and wheel
byte for byte. The `upgrade-windows-2025` artifact includes
`windows-rebuild.sha256`. The CI reviewer checks those three digests
against the installed files.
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

## Check the CI downloads

Use the CI workflow on `main` with 1,800 seconds per GC mode. For an
additional hour of Linux OrdersApi traffic, set `linux_orders_seconds`
to `3600`. The other three hosts each run eight waves. Keep the full
24-hour Linux trial on a dedicated host. Several short runs cannot
show that one process survives for a day.

To review a finished run, use an authenticated GitHub CLI and a clean
checkout of its exact commit. Set `CI_RUN` to the numeric run ID and
start with an unused output directory under the ignored `target` tree.

```sh
python3 -B tools/verify_ci.py --run "$CI_RUN" --seconds 1800 --linux-orders 3600 \
  --out "target/review-$CI_RUN"
```

For a push run use `--seconds 120` and omit `--linux-orders`.
The [review tool](../tools/verify_ci.py) checks the source revision, run
and workflow, verifies each downloaded archive against GitHub's size
and digest, and checks the four packaged SDKs and their bundle fixtures.
It verifies the linked proof files and recalculates the CI decision
from the raw measurements. It never executes the downloaded programs.
Keep `review.json` with the extracted directories. The `preview-release`
folder contains the staged downloads. GitHub's artifact digests identify
the CI output. A publisher signature is still required.

Use the same reviewed CI directory to [measure the five website
workloads](../site/README.md#performance-inputs) on Apple Silicon.
The measurements ZIP accompanies the release separately. Keep its
digest with the CI review and examine the reports before publication.

## Review the RC.4 runs

Use a full clone with `origin` pointing to the project and an authenticated
GitHub CLI with read access to Actions artifacts. From the repository root,
use fresh sibling directories for both tested revisions. These commands
leave the current checkout in place. The artifacts must still be retained
by GitHub.

```sh
git fetch origin ci/rehearse-1.0.0-rc.4
git worktree add --detach ../csxx-beta-review 45d1456f642725d121cfaa7dc3960bbea1575f0f
git worktree add --detach ../csxx-rc4-review e9500726064d1f3e85f0f5e86b7f7b6d9411592d
(
  set -e
  cd ../csxx-beta-review
  python3 -B tools/verify_ci.py --run 52213945357 --seconds 1800 --linux-orders 3600 \
    --out target/beta-review
  cd ../csxx-rc4-review
  python3 -B tools/verify_ci.py --rehearsal --run 52205258719 --seconds 1800 --linux-orders 3600 \
    --out target/rc-review
  python3 -B tools/replay_rc.py ../csxx-beta-review/target/beta-review target/rc-review \
    --out target/host-reviews --review-run 52320718785
)
```

Compare `manifest_sha256` in each CI `review.json` with the
[recorded digests](quality-results.md#tested-revisions). The third review
checks the four direct upgrade reports against those builds. The two CI
reviews each cover 20 of 25 release checks. The [additional desktop check](quality-results.md#remaining-release-checks)
requires a separate VS Code installation. Retain the reviews before removing
the worktrees.

## Rehearse the RC

Start a separate branch at the exact beta commit tested on `main`. Use
`ci/rehearse-1.0.0-rc.N` with an unused candidate number. Set `RC_VERSION`
to that version, for example `1.0.0-rc.5`. Leave the public version pins alone.

```sh
git switch -c "ci/rehearse-${RC_VERSION:?Set RC_VERSION first}"
python3 -B tools/rc_metadata.py --prepare "$RC_VERSION"
git diff --check
git diff
```

Review and commit the five version files together. Run
`python3 -B tools/rc_metadata.py` to check the single parent and all
changed bytes and modes. The tool rejects any other changes. If code
needs fixing, test a corrected beta first and use a fresh rehearsal branch.

Run [CI](../.github/workflows/ci.yml) manually on the pushed rehearsal
branch with `soak_seconds=1800` and `linux_orders_seconds=3600`. Like the
beta, this tests against the actual public SDK. After success, run
[RC upgrade rehearsal](../.github/workflows/rc-rehearsal.yml) on the
same branch with `beta_run` and `rc_run` set to the two CI run IDs.
This separate comparison exercises the beta-to-RC upgrade. It requires
at least the push workload on the parent and the long run on the RC.
The four jobs verify the downloaded archives before executing the
installers, SDKs and wheels, then record CLI, lock, cache, editor, source
bundle and database rollback results in `transition-*` artifacts.

Use the complete beta review directory from the parent checkout as
`BETA_REVIEW`. Check out the RC commit with its parent and set
`TRANSITION_RUN` to the completed upgrade workflow run ID. Verify the
two CI runs and the upgrade workflow using separate output directories.
The second command checks the four report archives and recomputes
each decision against the exact previous and candidate downloads.
Neither command executes downloaded programs.

```sh
python3 -B tools/verify_ci.py --rehearsal --run "$RC_RUN" --seconds 1800 --linux-orders 3600 \
  --out target/rc-review
python3 -B tools/replay_rc.py "$BETA_REVIEW" target/rc-review --out target/host-reviews \
  --review-run "$TRANSITION_RUN"
```

On a trusted desktop, repeat the native comparison with VS Code installed.

```sh
python3 -B tools/replay_rc.py "$BETA_REVIEW" target/rc-review --out target/transition --code code
```

Keep both reviews and the four host reports. The test uses the same
reference projects on each host. It does not replace independent projects,
signing, the 24-hour trial, publication or the candidate observation period.

## Staging and authentication

Collect the four tested SDK ZIPs and four tested wheels, the common VSIX
and the matching `CSharpX.Routing` package in `target/downloads`. CI produces
this set. To build the routing package locally, use the version from the
release compiler that produced the candidate SDK.

```sh
version=$(target/release/csxx --version | cut -d ' ' -f2)
target/release/csxx pack examples/CSharpX.Routing --version "$version" --output target/downloads
```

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
Each native run must start and finish on that clean revision. A source
archive nested inside a different repository cannot inherit its revision.

CI uses `--ci-seconds 10`, `120` or `1800` to require one clean revision,
the selected native workload on all four hosts, eight or more order waves
per host, and all host installation and upgrade checks. `--ci-linux-orders 3600` raises the
minimum to 3,600 waves for that Linux job. These options change only the
CI exit criterion. A green CI result can still have `qualified: false`. The
[roadmap](roadmap.md#release-decision) also requires release-owner review,
resolution of blocking issues and the later 1.0 candidate observation period.
