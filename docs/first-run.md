# Find and run a native program

Run `csxx --version` to identify the active [SDK](install.md).
If a build option is unavailable, check `csxx build --help` on that installation.

## Start in a writable folder

```sh
csxx doctor
csxx new console -o HelloWorld
csxx run HelloWorld
```

The program prints `Hello, World!`. Its source is in
`HelloWorld/Program.csxx` (or pass `--use-program-main` to scaffold an explicit
`Program.Main` class). Edit the greeting, save and run
`csxx check HelloWorld` to get source diagnostics without starting Clang.

## Launch outside the project

`csxx build` compiles a native program without starting it. Add
`--print-path` to capture the executable's absolute path, including the
Windows suffix if applicable. Run these commands **from the parent
directory** of `HelloWorld`.

On macOS or Linux, use a shell variable and quote it when launching.

```sh
program=$(csxx build HelloWorld --release --print-path) && "$program"
```

On Windows, use the PowerShell call operator.

```powershell
$program = csxx build HelloWorld --release --print-path
if ($LASTEXITCODE -eq 0) { & $program }
```

The greeting now comes from the executable under `HelloWorld/bin/Release`.
You can run it again from another directory. Launching this program does
not require the compiler, Clang or .NET. Programs that read relative files
resolve them from their working directory. Programs that use system
libraries, such as an HTTP client or database, may require additional
libraries on the target machine. The binary targets the build host.

## Editor integration

```sh
csxx build HelloWorld --release --json
```

A successful build writes one JSON object to stdout. On a Linux host it
might look like this.

```json
{"schema":1,"profile":"Release","executable":"/home/dev/HelloWorld/bin/Release/HelloWorld"}
```

The `profile` is `Debug` unless you pass `--release`. The `executable`
field reflects the project's `AssemblyName` or the single source file
name. Pass the value directly to your process launcher as a path. Avoid
evaluating it as shell code.

For the public 0.37 SDK, give `--output` an absolute directory if the
launcher may change folders. For example, in a POSIX shell use
`csxx publish HelloWorld --output "$PWD/release files" --json`.
The `output` field gives the directory and `executable` gives the file path.
With [0.42 and RC.4](stability.md#upgrading-from-037), both `build` and
`publish` report absolute paths with `--print-path` and `--json` even when
`--output` is relative.

Both reporting options perform a build and support the [incremental
cache](incremental-builds.md). Choose one option. Both require a path
representable as UTF-8. For a path containing a line break use JSON.
Diagnostics and build tracing go to stderr. Check for exit status zero
before using stdout. A failed compilation can leave an earlier executable
on disk, but it never reports that old file as a successful build.

## If a tool is missing

`csxx doctor` locates Clang, checks C headers, then links and runs a small
native program. The formatter is optional. If `CSXX_CLANG` points at the
wrong file, correct or unset it and rerun the command. Otherwise follow
the host-specific [installation instructions](https://github.com/CSharpX/csharpx-lang/blob/main/docs/install.md). The doctor
probe checks the base toolchain. It does not check every library your
application might use.

For an editor, `csxx doctor --json` returns a report even when a required
tool is missing. Read `ok`, the individual `status` and `error` fields,
and the optional `hint` string. A successful probe returns a null hint.
Missing required tools produce exit status 1. A missing `clang-format`
only affects `csxx fmt`.
