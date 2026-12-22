# Package managers

The public beta uses a project-owned Homebrew tap and provides WinGet manifests
for testing. Both refer to the **same SDK ZIPs** as the
[GitHub release](https://github.com/CSharpX/csharpx-lang/releases).
They pin the exact tag and SHA-256 hashes. The short commands
`brew install csharpx` on a fresh machine and `winget install CSharpX.SDK`
depend on acceptance into the respective public indexes.

## Homebrew

Use the fully qualified formula name from the
[CSharpX tap](https://github.com/CSharpX/homebrew-tap).

```sh
brew install csharpx/tap/csharpx
csxx new console -o HelloWorld
csxx run HelloWorld
```

The last command prints `Hello, World!`. Use a writable directory.
The formula installs the whole SDK in `$(brew --prefix csharpx)/libexec`
and exposes `csxx` on Homebrew's normal path.

- Apple Silicon and Intel Macs use the Xcode Command Line Tools. Ensure
  `xcrun clang --version` reports Clang 15 or newer. Use `xcode-select --install`
  if the tools are missing.
- Linux x86-64 targets Ubuntu 24.04 with glibc and `build-essential`.
  The formula depends on Homebrew LLVM and sets the compiler search path
  for `csxx`. HTTP and SQLite projects also need `libcurl4-openssl-dev` and
  `libsqlite3-dev` respectively. Older glibc versions and musl are untested.

Run `brew test csharpx/tap/csharpx` to check the installed version and
compile the greeting. Use `brew upgrade csharpx/tap/csharpx` to upgrade
or `brew uninstall csharpx/tap/csharpx` to remove it.

## Windows x64

The [installer script](../install.ps1) is the simpler automated setup path.
These commands are for testing WinGet 1.10+ in an environment that
[permits local manifests](https://learn.microsoft.com/windows/package-manager/winget/install#local-manifests).
Download the matching manifest bundle from the release, check its SHA-256
against `SHA256SUMS`, then run the following in PowerShell.

```powershell
Expand-Archive .\csharpx-winget-0.35.1-beta.1.zip .\csharpx-manifest
winget validate .\csharpx-manifest
winget install --manifest .\csharpx-manifest --dependency-source winget
```

WinGet reads the nested portable executable from the Windows SDK ZIP and
registers `csxx`. The manifest requests `LLVM.LLVM` 15+ from the WinGet
source. Install the Visual Studio C++ Build Tools with the Windows SDK
separately. Open a new x64 developer terminal and run `csxx doctor`.
If necessary, set `$env:CSXX_CLANG` to the full path of `clang.exe`.
Then run `csxx new console -o HelloWorld` and `csxx run HelloWorld`.

## Python (`pip`, `pipx`, and `uv`)

`tools/package_pypi.py` packages the four verified platform SDK archives as
self-contained PEP 427 binary wheels (`.whl`) alongside a PEP 625 source
distribution (`.tar.gz`). Each platform wheel bundles the verified `csxx`
compiler binary and exposes the `csxx` console script entry point:

- `csharpx-<pep440>-py3-none-macosx_11_0_arm64.whl` (Apple Silicon macOS)
- `csharpx-<pep440>-py3-none-macosx_10_15_x86_64.whl` (Intel macOS)
- `csharpx-<pep440>-py3-none-manylinux_2_35_x86_64.whl` (Linux x86-64)
- `csharpx-<pep440>-py3-none-win_amd64.whl` (Windows x86-64)

Install a wheel directly from a GitHub Release URL with `pip` or `uv tool`,
or publish the staged wheels and sdist to PyPI with `twine upload`:

```sh
python3 -m pip install csharpx-<pep440>-py3-none-<platform>.whl
# or isolated CLI environment via uv:
uv tool install --from csharpx-<pep440>-py3-none-<platform>.whl csharpx
```

When installed from the `.tar.gz` source distribution on a supported host,
the `csxx` launcher downloads `SHA256SUMS` and the matching GitHub Release
SDK archive over HTTPS, verifies the SHA-256 digest before extraction, and
caches the SDK under `~/.csharpx/pypi-<version>` (or `%LOCALAPPDATA%\CSharpX`).

## Release checks

The public installer scripts at the repository root target the released
0.35.1-beta.1 SDK. Keep those pins, the links in the root README and
[installation guide](../docs/install.md), and the public WinGet example
above together. Update them after the next SDK has been published and its
downloads verified.

Cargo.toml determines the candidate SDK version. The clean-install check
and release staging both validate the public pins and links, then write
copies of both scripts into a fresh temporary directory. Only the SDK pin
changes. The LLVM-MinGW download and its checksum stay intact.
The clean-install check runs the host's copy in an isolated user profile.

```sh
python3 tools/verify_install.py target/sdk/csharpx-sdk-*.zip
```

Use a directory containing only the host's current SDK ZIP for this check.
On Windows pass the ZIP path and add `--with-llvm` to test the private
toolchain as well.

Generate the packages only from SDKs built and verified at the same commit.
Collect all four ZIPs, the matching VSIX and the routing package from CI
in `target/downloads`. Staging requires a fresh output directory. It checks
the archive layout and host binaries, generates both installers and
package-manager files, then hashes all the assets. A checksum list cannot
establish provenance by itself. Only use artifacts from a trusted build.

```sh
python3 tools/verify_packages.py
python3 tools/prepare_release.py target/downloads target/release-assets
python3 tools/package_managers.py --assets target/release-assets --output target/packages
python3 tools/verify_packages.py --assets target/release-assets
(cd target/release-assets && sha256sum -c SHA256SUMS)
```

Use `shasum -a 256 -c SHA256SUMS` on macOS. The first check runs offline
with fixtures and rejects public version drift, missing or malformed SDKs
and ambiguous or incorrect checksums. On a Windows runner with only
the Windows ZIP, pass `--winget-sdk PATH` to `verify_packages.py`. It runs
`winget validate` when the CLI is available. For additional schema checks,
install PyYAML and jsonschema in a test environment and pass `--schemas DIR`.
Store Microsoft's [1.10 schemas](https://github.com/microsoft/winget-cli/tree/master/schemas/JSON/manifests/v1.10.0)
there as `installer.json`, `defaultLocale.json` and `version.json`.

1. Publish the contents of `target/release-assets` together, including the
   two generated installers, `csharpx-winget-<version>.zip`, `csharpx.rb`
   and `SHA256SUMS`. Retain the SDK archives byte for byte. The website
   requires a verified manifest for that checkout and checks the installer
   sizes and digests before displaying the candidate commands.
2. After the downloads work, publish `Formula/csharpx.rb` from the
   generated output to [the project tap](https://docs.brew.sh/How-to-Create-and-Maintain-a-Tap).
   [Homebrew core](https://docs.brew.sh/Acceptable-Formulae) requires a
   stable release and a source build for native software.
3. Test the manifest in a clean Windows environment. To seek public
   indexing, follow the [WinGet submission guide](https://learn.microsoft.com/windows/package-manager/package/repository)
   and submit just the generated `manifests/c/CSharpX/SDK/<version>/` folder
   to `microsoft/winget-pkgs`. Confirm discovery with
   `winget show --id CSharpX.SDK --exact --source winget` after acceptance.

Generation and verification are local operations. Neither publishes a tap,
changes WinGet settings or submits a package.
