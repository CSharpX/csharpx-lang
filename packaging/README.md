# Package managers

The preview uses a project-owned Homebrew tap and provides WinGet manifests
for testing. Both refer to the **same SDK ZIPs** as the
[GitHub release](https://github.com/CSharpX/csharpx-lang/releases).
They pin the exact tag and SHA-256 hashes. The short commands
`brew install csharpx` on a fresh machine and `winget install CSharpX.SDK`
depend on acceptance into the respective public indexes.

## Homebrew

Once the release and its [tap](https://github.com/CSharpX/homebrew-tap)
are published, use the fully qualified formula name.

```sh
brew install csharpx/tap/csharpx
csxx new HelloWorld
csxx run HelloWorld
```

The last command prints `Hello, CSharpX!`. Use a writable directory.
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

The [installer script](../install.ps1) is the simpler preview path.
These commands are for testing WinGet 1.10+ in an environment that
[permits local manifests](https://learn.microsoft.com/windows/package-manager/winget/install#local-manifests).
Download the matching manifest bundle from the release, check its SHA-256
against `SHA256SUMS`, then run the following in PowerShell.

```powershell
Expand-Archive .\csharpx-winget-0.19.0-alpha.1.zip .\csharpx-manifest
winget validate .\csharpx-manifest
winget install --manifest .\csharpx-manifest --dependency-source winget
```

WinGet reads the nested portable executable from the Windows SDK ZIP and
registers `csxx`. The manifest requests `LLVM.LLVM` 15+ from the WinGet
source. Install the Visual Studio C++ Build Tools with the Windows SDK
separately. Open a new x64 developer terminal and run `csxx doctor`.
If necessary, set `$env:CSXX_CLANG` to the full path of `clang.exe`.
Then run `csxx new HelloWorld` and `csxx run HelloWorld`.

## Release checks

Generate the packages only from SDKs built and verified at the same commit.
Place all four final ZIPs in one directory. The tool reads the version
from Cargo.toml, checks archive layout, hashes each file and checks
`SHA256SUMS` if present. A checksum list cannot establish provenance by
itself. Only use release artifacts from a trusted build.

```sh
python3 tools/verify_packages.py
python3 tools/package_managers.py --assets target/release-assets --output target/packages
python3 tools/verify_packages.py --assets target/release-assets
```

The first check runs offline with fixtures and rejects missing or malformed
SDKs and ambiguous or incorrect checksums. On a Windows runner with only
the Windows ZIP, pass `--winget-sdk PATH` to `verify_packages.py`. It runs
`winget validate` when the CLI is available. For additional schema checks,
install PyYAML and jsonschema in a test environment and pass `--schemas DIR`.
Store Microsoft's [1.10 schemas](https://github.com/microsoft/winget-cli/tree/master/schemas/JSON/manifests/v1.10.0)
there as `installer.json`, `defaultLocale.json` and `version.json`.

1. Include `target/packages/csharpx-winget-0.19.0-alpha.1.zip` and
   `target/packages/Formula/csharpx.rb` in the release and final checksums.
   Retain the SDK archives byte for byte.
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
