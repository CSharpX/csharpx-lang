# Source packages

The preview distributes an independent library as a `.csxxpkg` file. The package contains source text and metadata. The consumer compiles it together with the rest of the program. No package build scripts run during installation. Only use dependencies you trust. Checking the digest verifies the bytes, while reviewing the source establishes what code you are importing.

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

## Format and limits

- Format 1 is UTF-8 JSON with `format`, `name`, `version` and an ordered `sources` array of `path` and `source` pairs. The encoder uses deterministic path order and preserves the source text, including line endings.
- Package names use ASCII letters, digits, periods, underscores and hyphens. Use an exact semantic version such as `1.2.0` or `1.2.0-alpha.1`.
- The preview accepts standalone library projects with 1–512 portable `.csxx` paths and at most 8 MiB of encoded JSON. It rejects absolute or parent paths, case collisions and platform device names.
- Package archives cannot include project dependencies or native source files. Use `ProjectReference` for local multi-project development. There is no central registry, version-range resolver or automatic update service in this preview.
