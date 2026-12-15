# CSharpX editor support

The VS Code extension and the standalone [Language Server Protocol](https://microsoft.github.io/language-server-protocol/) server share completion, Go to Definition, and compiler diagnostics. Both use only built-in Node.js modules. VS Code runs the engine in its extension host. Other editors can start the stdio server.

## Install the VS Code extension

From the repository root, package the extension using Python 3 and install the local VSIX. On Windows, use `python` if your interpreter has that name.

```sh
python3 editors/vscode/build_vsix.py
code --install-extension target/sdk/csharpx-0.3.0.vsix
```

If you already have the VSIX, use **Extensions: Install from VSIX...** in the Command Palette and select the file. The extension ships separately from the compiler. Put `csxx` on `PATH` or configure the executable path in the extension settings.

## Try the extension from source

For development without installing the VSIX, start an Extension Development Host with the Catalog example from the repository root.

```sh
code --new-window --extensionDevelopmentPath="$PWD/editors/vscode" "$PWD/examples/Catalog"
```

Open `Program.csxx` and place the cursor just after the dot in `item.Value`. Trigger suggestions to see `Key` as a string and `Value` as an integer. Press **F12** on `Value` or `Entries.Create` to open its declaration in the referenced `Collections/Entry.csxx` file. These features need a compiler with the `csxx symbols` command.

Use the Command Palette to select **CSharpX: Check Project** or **CSharpX: Run Project**. Each command saves the active file first. Save other modified files before checking the entire project.

The extension reuses VS Code's built-in C# grammar for `.csxx` and XML highlighting for `.csxxproj`. Existing file associations that select C# also work. The compiler provides the build and diagnostic commands. A prebuilt `csxx` requires no Cargo installation. Native builds require Clang and the system linker.

| Setting | Default | Purpose |
| --- | --- | --- |
| `csharpx.compilerPath` | `csxx` | Executable on PATH or a path to a local compiler. For a workspace-local copy, use `${workspaceFolder}/.tools/csxx`. |
| `csharpx.checkOnSave` | `true` | Check saved files on open and save, and query project declarations on demand. Set to `false` to disable all automatic compiler calls. |
| `csharpx.runArguments` | `[]` | An array of individual arguments passed after `--`. Arguments with spaces stay intact. |

The extension searches for the nearest `.csxxproj` up to the workspace root. Without a manifest it passes the active source file to the compiler. If several manifests share a directory, open one explicitly. The working directory is the folder containing the selected file or manifest.

In [Restricted Mode](https://code.visualstudio.com/docs/editing/workspaces/workspace-trust), highlighting, local completions and local definition lookup remain available. Project symbols, compiler checks and execution require workspace trust. Only **Run Project** launches the user's program.

## Standalone language server

Use Node.js 18 or newer. Configure your editor to launch the following command from the repository root, or provide an absolute path to `server.js`.

```sh
node editors/vscode/server.js
```

The server speaks JSON-RPC over standard input and output with LSP `Content-Length` framing. It accepts full document synchronization, UTF-16 positions, `textDocument/completion`, `textDocument/definition`, and open, save and close notifications. The optional `initializationOptions` object accepts `compilerPath` and `checkOnSave`. Pass an absolute path or command name directly. Standalone clients choose their own trust policy. Set `checkOnSave` to `false` to disable compiler execution.

## Scope and verification

Both adapters use `csxx symbols` to find declarations in saved sibling files and local `ProjectReference` dependencies. They recognize namespace imports, qualified names, public methods and generic fields. Results are cached for up to five seconds and cleared on save. Diagnostics report the compiler's first error in the saved project.

The active buffer is scanned locally so edits affect suggestions immediately, even when a statement is incomplete or the compiler is unavailable. Local type inference covers common declarations, constructors, simple generic calls and array iteration. Complex expressions and ambiguous names may yield incomplete or incorrect suggestions. Save changes in other files before navigating to their declarations.

Run the dependency-free tests from the repository root.

```sh
node --test editors/vscode/test/editor.test.js
```

The tests cover completion, definitions, workspace boundaries, command arguments, workspace trust, UTF-8 framing, UTF-16 source locations and LSP shutdown. The stdio test uses a temporary stand-in for the compiler. Set the `CSXX_TEST_COMPILER` environment variable to the path of a built `csxx` executable to also verify the real Catalog project reference.

[MIT license](https://github.com/CSharpX/csharpx-lang/blob/main/LICENSE)
