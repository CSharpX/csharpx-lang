# Source packages

CSharpX distributes an independent library as a `.csxxpkg` file. The package contains source text and metadata. The consumer compiles it together with the rest of the program. No package build scripts run during installation. Only use dependencies you trust. Checking the digest verifies the bytes, while reviewing the source establishes what code you are importing.

## Try it locally

From the repository or extracted SDK root, with `csxx` on `PATH`, run the following commands.

```sh
csxx pack examples/Catalog/Collections --version 1.0.0 --output packages
csxx new Inventory
csxx add packages/Demo.Collections.1.0.0.csxxpkg --project Inventory
csxx symbols Inventory
```

Replace `Inventory/Program.csxx` with this program.

```csharp
using System;
using Demo.Collections;

var item = Entries.Create<string, int>("tea", 3);
Console.WriteLine(item.Key + " = " + item.Value);
```

`csxx run Inventory` prints `tea = 3`. Commit the updated `.csxxproj` and make the referenced package available at the same relative path for other developers. They can run `csxx restore Inventory` and then build offline.

## Use HTTPS

Publish the file on a static HTTPS server. Get its SHA-256 from a trusted source. The `pack` command prints the digest alongside the output path. The following example uses the sample package in this repository.

```sh
csxx new OnlineInventory
csxx add https://raw.githubusercontent.com/CSharpX/csharpx-lang/main/examples/Packages/Demo.Collections.1.0.0.csxxpkg --project OnlineInventory --sha256 d75e1625821dd153343ed8c00eb152298a0a0ce813d644e0bf999cf4bb2a3615
csxx restore OnlineInventory
csxx symbols OnlineInventory
```

Only explicit `add` and `restore` commands can download packages. HTTPS requires `curl` on the host. Use a public URL ending in `.csxxpkg`, without credentials, a query or a fragment. The client allows up to four HTTPS redirects. Ordinary builds, checks and editor requests do not perform network access.

## Reproducibility

The project manifest carries the exact pin, including the name, version, source and digest.

```xml
<ItemGroup>
  <PackageReference Include="Demo.Collections" Version="1.0.0"
    Source="../packages/Demo.Collections.1.0.0.csxxpkg"
    Sha256="d75e1625821dd153343ed8c00eb152298a0a0ce813d644e0bf999cf4bb2a3615" />
</ItemGroup>
```

Local paths passed to `add` are relative to the current working directory. Stored paths are relative to the declaring project. The cache lives in `obj/packages/<sha256>`. Each load verifies the archive, metadata and extracted source bytes. To recover from a modified cache, move the affected digest directory aside and run `csxx restore`. Restore refuses a changed download. Extra files in the cache are ignored. Packages shared by multiple projects are compiled once. Conflicting pins for the same package name are errors.

## SemVer registry resolution and `csxx.lock`

In addition to direct `.csxxpkg` file and HTTPS pins, CSharpX supports transitive SemVer dependency resolution, central registry indices (`index.json` via `--registry <path-or-url>` or `CSXX_REGISTRY`), and deterministic `csxx.lock` lockfiles:

```sh
csxx add Demo.Core --version "^1.2.0" --registry ./registry/index.json --project App
csxx restore App --registry ./registry/index.json
csxx restore App --locked
```

- **SemVer ranges**: `PackageReference` accepts exact versions (`1.2.3`) as well as caret (`^1.2.0`), tilde (`~1.2.0`), wildcard (`1.*`), and comparator ranges (`>=1.0.0 <2.0.0`).
- `csxx restore` resolves transitive package dependencies, unifies diamond dependencies via backtracking and verifies archive digests. Format 1 of `csxx.lock` sorts packages by name and each dependency list by `Name@Version`. The loader visits dependencies before their consumers.
- **CI lock enforcement**: Passing `--locked` to `csxx restore` fails immediately if `csxx.lock` is missing or out of sync with `.csxxproj`, without mutating the lockfile.

## Format and limits

- The reader and writer use format 1. A deterministic UTF-8 JSON archive has `format`, `name`, `version`, optional `dependencies` and an ordered `sources` array of `path` and `source` pairs. A dependency has a name and version range. Direct sources also require a SHA-256 pin.
- Starting with 0.40, `pack` includes the library's project symbols as file-local `#define` directives. Imports declared with `global using` apply across that package's subdirectories. Consumer symbols and imports remain separate. Use explicit imports in portable sources. If a library depends on `ImplicitUsings` from its manifest, `pack` checks it without those imports and reports the missing ones. Repack old archives if the original build depended on unrecorded project settings.
- Package names use ASCII letters, digits, periods, underscores and hyphens.
- Library packages accept 1–512 portable `.csxx` paths and at most 8 MiB of encoded JSON, rejecting absolute or parent paths, case collisions, and platform device names.

## Preview library bundles (`.csxxlib`)

`--emit-csxxlib` packages the full source text, conditional symbols, imports and LLVM bitcode for one target and memory profile. The archive exposes implementation source. Use [source packages](#source-packages) for versioned distribution.

```sh
csxx build MathKit --release --emit-csxxlib
```

Reference the resulting artifact in a consumer `.csxxproj`:

```xml
<ItemGroup>
  <CsxxLibReference Include="../MathKit/bin/Release/MathKit.csxxlib" />
</ItemGroup>
```

On import the compiler checks the bitcode digest, extracts the bundled sources
and runs the source pipeline, including normal cache lookup. Linking from bitcode
alone remains experimental and is unavailable through this reference. Rebuild
the library if the target or memory profile differs (`CSXX2012`).

Each project's `<DefineConstants>` applies to its own files, including when
reached through a `ProjectReference`. A source package receives platform and
memory profile symbols. A schema 2 bundle preserves the symbols and global
imports of each original project, including transitive references. The reader
also accepts schema 1 as a single unit with the archive's symbol list. Rebuild
a schema 1 bundle with nested projects to recover their separate scopes.
