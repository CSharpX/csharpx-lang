"""CSharpX Python distribution providing the `csxx` compiler and SDK."""

from __future__ import annotations

from pathlib import Path

__version__ = "0.34.0a1"
SDK_VERSION = "0.34.0-alpha.1"
REPOSITORY = "https://github.com/CSharpX/csharpx-lang"


def bundled_sdk_root() -> Path | None:
    """Return the SDK directory bundled inside a platform wheel, if present."""
    root = Path(__file__).resolve().parent / "sdk"
    exe = "csxx.exe" if Path("a").drive or __import__("os").name == "nt" else "csxx"
    if (root / "bin" / exe).is_file():
        return root
    return None
