"""Build a reproducible, dependency-free VSIX for local installation."""

import json
from pathlib import Path
from xml.etree import ElementTree as xml
from zipfile import ZipFile, ZipInfo

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
FILES = (
    "package.json",
    "README.md",
    "extension.js",
    "completion.js",
    "calls.js",
    "functional.js",
    "Collections.txt",
    "Concurrent.txt",
    "System.txt",
    "Buffers.txt",
    "Interop.txt",
    "Intrinsics.txt",
    "Utf8Parser.txt",
    "BinaryPrimitives.txt",
    "XxHash32.txt",
    "IO.txt",
    "Http.txt",
    "Sqlite.txt",
    "Postgres.txt",
    "Json.txt",
    "Tasks.txt",
    "Functional.txt",
    "OsSystems.txt",
    "types.js",
    "lexical.js",
    "symbols.js",
    "references.js",
    "semantic.js",
    "inlay.js",
    "actions.js",
    "checks.js",
    "documents.js",
    "server.js",
    "language-configuration.json",
    "syntaxes/csharpx.tmLanguage.json",
)


def manifest(package):
    root = xml.Element("PackageManifest", Version="2.0.0",
                       xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011")
    metadata = xml.SubElement(root, "Metadata")
    xml.SubElement(metadata, "Identity", Language="en-US", Id=package["name"],
                   Publisher=package["publisher"], Version=package["version"])
    xml.SubElement(metadata, "DisplayName").text = package["displayName"]
    xml.SubElement(metadata, "Description").text = package["description"]
    xml.SubElement(metadata, "Categories").text = ",".join(package["categories"])
    properties = xml.SubElement(metadata, "Properties")
    xml.SubElement(properties, "Property", Id="Microsoft.VisualStudio.Code.Engine",
                   Value=package["engines"]["vscode"])
    xml.SubElement(properties, "Property", Id="Microsoft.VisualStudio.Code.ExecutesCode",
                   Value="true")
    xml.SubElement(metadata, "License").text = "extension/LICENSE.txt"
    installation = xml.SubElement(root, "Installation")
    xml.SubElement(installation, "InstallationTarget", Id="Microsoft.VisualStudio.Code")
    xml.SubElement(root, "Dependencies")
    assets = xml.SubElement(root, "Assets")
    for kind, file in (
        ("Code.Manifest", "package.json"),
        ("Services.Content.Details", "README.md"),
        ("Services.Content.License", "LICENSE.txt"),
    ):
        xml.SubElement(assets, "Asset", Type=f"Microsoft.VisualStudio.{kind}",
                       Path=f"extension/{file}", Addressable="true")
    return xml.tostring(root, encoding="utf-8", xml_declaration=True)


def content_types():
    root = xml.Element("Types", xmlns="http://schemas.openxmlformats.org/package/2006/content-types")
    for extension, content_type in (
        ("vsixmanifest", "text/xml"),
        ("json", "application/json"),
        ("js", "application/javascript"),
        ("md", "text/markdown"),
        ("txt", "text/plain"),
    ):
        xml.SubElement(root, "Default", Extension=extension, ContentType=content_type)
    return xml.tostring(root, encoding="utf-8", xml_declaration=True)


def main():
    package = json.loads((HERE / "package.json").read_bytes())
    name = f"{package['name']}-{package['version']}.vsix"
    output = ROOT / "target" / "sdk" / name
    output.parent.mkdir(parents=True, exist_ok=True)

    entries = {
        "[Content_Types].xml": content_types(),
        "extension.vsixmanifest": manifest(package),
        "extension/LICENSE.txt": (ROOT / "LICENSE").read_bytes(),
    }
    entries.update((f"extension/{file}", (HERE / file).read_bytes()) for file in FILES)
    with ZipFile(output, "w") as archive:
        for path, data in sorted(entries.items()):
            # Fixed timestamps, permissions and uncompressed bytes on every host.
            info = ZipInfo(path, date_time=(1980, 1, 1, 0, 0, 0))
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            archive.writestr(info, data)

    print(output)


if __name__ == "__main__":
    main()
