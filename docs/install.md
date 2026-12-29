# Install the CSharpX public beta

The scripts target [v0.37.0-beta.1](https://github.com/CSharpX/csharpx-lang/releases/tag/v0.37.0-beta.1).
They install a prebuilt
compiler, examples and documentation for your user account. You can build
and run projects without Rust, Cargo or .NET.

Check `csxx --version` after installation. The matching [VS Code extension](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0.vsix)
is 0.37.0. The [0.42 development build and RC.4 rehearsal](quality-results.md)
are separate from these downloads. To test the changes locally, [build
from source](../README.md#build-from-source) in a separate directory and
read the [migration guide](stability.md#upgrading-from-037).

## macOS and Linux

On Apple Silicon or Intel macOS, install Xcode Command Line Tools if needed
with `xcode-select --install`. On Ubuntu 24.04 x86-64, install the native
build tools and download utilities with
`sudo apt install clang build-essential curl unzip`. Other Linux distributions
need a compatible glibc, Clang 15+, system headers and a linker.

In a fresh directory, download and review the script, then run it as your
own user.

```sh
curl -fsSLO https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/install.sh
sh install.sh
export PATH="$HOME/.csharpx/bin:$PATH"
```

On Ubuntu 24.04 x86-64 you can start with just `curl`, `sudo` and current
apt package lists. Run `sh install.sh --with-tools` in place of the second
command to request `sudo apt-get install clang build-essential unzip libcurl4-openssl-dev libsqlite3-dev`.
Review apt's confirmation prompt. The default installer leaves system
packages untouched.

The last command enables `csxx` immediately. The installer also adds a guarded
PATH entry for future Bash or Zsh sessions. It skips symlinked profiles.
Use `sh install.sh --no-modify-path` to leave your shell files untouched,
or add `$HOME/.csharpx/bin` yourself for another shell.

On Ubuntu, projects that use HTTP clients or SQLite also need
`libcurl4-openssl-dev` or `libsqlite3-dev` respectively.

## Windows x64

Use 64-bit PowerShell on Windows 10 or 11 with the system `tar.exe`.
Download and review the script in a fresh directory before running it.

```powershell
Invoke-WebRequest -UseBasicParsing https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/install.ps1 -OutFile install.ps1
.\install.ps1 -WithLLVM
```

`-WithLLVM` downloads [LLVM-MinGW 20261202](https://github.com/mstorsjo/llvm-mingw/releases/tag/20261202)
(191 MB) and verifies the SHA-256 digest pinned in the installer. It keeps
the compiler and linker private to this SDK. You can omit the flag if you
already use Clang 15+ on PATH with Visual Studio C++ Build Tools and the
Windows SDK in Developer PowerShell. An explicit `CSXX_CLANG` overrides
automatic compiler discovery.

The script adds the version's `bin` directory to this PowerShell process
and your user PATH for future sign-ins. Existing terminal applications may
retain their old environment. Use `-NoModifyPath` to skip both changes.
If local policy prevents running scripts, use the manual ZIP installation
below, WinGet (`csharpx-winget-0.37.0-beta.1.zip`), or a Python `.whl` wheel
with your system toolchain.

## Package managers (Homebrew, Python `pip` / `uv`, WinGet)

- **Homebrew (macOS & Linux x64):** `brew install csharpx/tap/csharpx`
- **Python `pip` / `uv`:** Install the platform `.whl` from the release with `pip install <wheel-url>` or `uv tool install --from <wheel-url> csharpx` (for example [macOS ARM64](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1-py3-none-macosx_11_0_arm64.whl), [macOS Intel](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1-py3-none-macosx_10_15_x86_64.whl), [Linux x64](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1-py3-none-manylinux_2_35_x86_64.whl), or [Windows x64](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-0.37.0b1-py3-none-win_amd64.whl)).
- **WinGet (Windows x64):** Download and extract [csharpx-winget-0.37.0-beta.1.zip](https://github.com/CSharpX/csharpx-lang/releases/download/v0.37.0-beta.1/csharpx-winget-0.37.0-beta.1.zip), then run `winget install --manifest .\csharpx-manifest --dependency-source winget` (see [packaging/README.md](../packaging/README.md)).

## First run

From an empty working directory, run

```sh
csxx new console -o HelloWorld
csxx run HelloWorld
```

The program prints `Hello, World!`. Edit `HelloWorld/Program.csxx` and
run the second command again. `csxx doctor` tests native compilation and
linking. The optional formatter requires `clang-format`.

## Manual and offline installs

Download the matching SDK ZIP and `SHA256SUMS` from the same release.
The checksums detect corrupt downloads. They come from the same publisher
as the ZIP and provide no independent signature. To install manually,
compare the archive hash against the entry with that exact filename
(`shasum -a 256` on macOS, `sha256sum` on Linux or `Get-FileHash` on Windows).
Extract the archive once, then run `bin/csxx` or `bin\csxx.exe` from inside
the extracted directory with your system toolchain.

To automate an offline installation, put the ZIP and `SHA256SUMS` in a
directory and pass it to the script using `--asset-dir DIR` on Unix or
`-AssetDir DIR` on Windows. For `-WithLLVM`, include
`llvm-mingw-20261202-ucrt-x86_64.zip` from the linked upstream release in
that directory too. If missing, the installer attempts to download that
toolchain. Both scripts verify the SDK checksum, compiler version and
native linking before selecting the new installation.

## Reinstall or remove

Reinstalling the same compiler preserves edits to the bundled examples.
The installers stop if a different compiler already occupies the same
version directory. Back up your projects before removing an SDK.

- On Unix, the SDK lives in `~/.csharpx/0.37.0-beta.1`. Remove that
  directory and the `~/.csharpx/bin/csxx` symlink if it points there.
  To stop using CSharpX entirely, remove the `# CSharpX SDK` block from
  the shell profile named by the installer.
- On Windows, remove `%LOCALAPPDATA%\CSharpX\0.37.0-beta.1\bin` from
  your user PATH, then delete the version directory. It includes any
  private toolchain installed with `-WithLLVM`.
