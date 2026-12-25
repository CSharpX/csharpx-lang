//! Target triple parsing, canonicalization, and target-specific platform metadata
//! for multi-target native and WebAssembly cross-compilation.
use crate::llvm::ffi::TargetArch;
use anyhow::{Result, bail};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetOs {
    Linux,
    MacOs,
    Windows,
    Ios,
    Android,
    Wasm,
    Wasi,
    None,
    Uefi,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetSpec {
    pub triple: &'static str,
    pub os: TargetOs,
    pub arch: TargetArch,
}

pub const SUPPORTED_TARGETS: &[TargetSpec] = &[
    TargetSpec {
        triple: "x86_64-unknown-linux-gnu",
        os: TargetOs::Linux,
        arch: TargetArch::X86_64SysV,
    },
    TargetSpec {
        triple: "aarch64-unknown-linux-gnu",
        os: TargetOs::Linux,
        arch: TargetArch::AArch64,
    },
    TargetSpec {
        triple: "x86_64-apple-darwin",
        os: TargetOs::MacOs,
        arch: TargetArch::X86_64SysV,
    },
    TargetSpec {
        triple: "aarch64-apple-darwin",
        os: TargetOs::MacOs,
        arch: TargetArch::AArch64,
    },
    TargetSpec {
        triple: "x86_64-pc-windows-msvc",
        os: TargetOs::Windows,
        arch: TargetArch::X86_64Win64,
    },
    TargetSpec {
        triple: "aarch64-pc-windows-msvc",
        os: TargetOs::Windows,
        arch: TargetArch::AArch64Win64,
    },
    TargetSpec {
        triple: "wasm32-unknown-unknown",
        os: TargetOs::Wasm,
        arch: TargetArch::Wasm32,
    },
    TargetSpec {
        triple: "wasm32-wasip1",
        os: TargetOs::Wasi,
        arch: TargetArch::Wasm32,
    },
    TargetSpec {
        triple: "aarch64-apple-ios",
        os: TargetOs::Ios,
        arch: TargetArch::AArch64,
    },
    TargetSpec {
        triple: "aarch64-linux-android",
        os: TargetOs::Android,
        arch: TargetArch::AArch64,
    },
    TargetSpec {
        triple: "aarch64-unknown-none",
        os: TargetOs::None,
        arch: TargetArch::AArch64,
    },
    TargetSpec {
        triple: "x86_64-unknown-none",
        os: TargetOs::None,
        arch: TargetArch::X86_64SysV,
    },
    TargetSpec {
        triple: "x86_64-unknown-uefi",
        os: TargetOs::Uefi,
        arch: TargetArch::X86_64Win64,
    },
    TargetSpec {
        triple: "riscv64gc-unknown-none-elf",
        os: TargetOs::None,
        arch: TargetArch::RiscV64,
    },
];

impl TargetSpec {
    pub fn host() -> Self {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            SUPPORTED_TARGETS[3]
        } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            SUPPORTED_TARGETS[2]
        } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
            SUPPORTED_TARGETS[1]
        } else if cfg!(all(windows, target_arch = "aarch64")) {
            SUPPORTED_TARGETS[5]
        } else if cfg!(windows) {
            SUPPORTED_TARGETS[4]
        } else {
            SUPPORTED_TARGETS[0]
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        let normalized = match raw.trim() {
            "linux-x64" | "linux-x86_64" => "x86_64-unknown-linux-gnu",
            "linux-arm64" | "linux-aarch64" => "aarch64-unknown-linux-gnu",
            "macos-x64" | "macos-x86_64" | "osx-x64" => "x86_64-apple-darwin",
            "macos-arm64" | "macos-aarch64" | "osx-arm64" | "arm64-apple-darwin" => {
                "aarch64-apple-darwin"
            }
            "windows-x64" | "win-x64" | "x86_64-w64-mingw32" => "x86_64-pc-windows-msvc",
            "windows-arm64" | "win-arm64" | "aarch64-w64-mingw32" => "aarch64-pc-windows-msvc",
            "wasm" | "wasm32" | "browser-wasm" => "wasm32-unknown-unknown",
            "wasi" | "wasm32-wasi" | "wasi-wasm" => "wasm32-wasip1",
            "ios" | "ios-arm64" | "iossimulator-arm64" | "arm64-apple-ios" => "aarch64-apple-ios",
            "android" | "android-arm64" | "aarch64-linux-android28" | "aarch64-linux-android24" => {
                "aarch64-linux-android"
            }
            "arm64-none" | "aarch64-none" | "aarch64-none-elf" => "aarch64-unknown-none",
            "x64-none" | "x86_64-none" | "x86_64-none-elf" => "x86_64-unknown-none",
            "uefi" | "uefi-x64" | "x86_64-uefi" => "x86_64-unknown-uefi",
            "riscv64" | "riscv64-none" | "riscv64-unknown-none-elf" => "riscv64gc-unknown-none-elf",
            other => other,
        };
        if let Some(&spec) = SUPPORTED_TARGETS.iter().find(|t| t.triple == normalized) {
            return Ok(spec);
        }
        let list = SUPPORTED_TARGETS
            .iter()
            .map(|t| t.triple)
            .collect::<Vec<_>>()
            .join(", ");
        bail!("error CSXX4009: unsupported target triple '{raw}' (supported: {list})")
    }

    pub fn is_host(self) -> bool {
        self == Self::host()
    }

    pub fn is_wasm(self) -> bool {
        matches!(self.os, TargetOs::Wasm | TargetOs::Wasi)
    }

    pub fn is_wasi(self) -> bool {
        self.os == TargetOs::Wasi
    }

    pub fn is_windows(self) -> bool {
        self.os == TargetOs::Windows
    }

    pub fn is_macos(self) -> bool {
        self.os == TargetOs::MacOs
    }

    pub fn is_ios(self) -> bool {
        self.os == TargetOs::Ios
    }

    pub fn is_linux_family(self) -> bool {
        matches!(self.os, TargetOs::Linux | TargetOs::Android)
    }

    pub fn is_bare_metal(self) -> bool {
        matches!(self.os, TargetOs::None | TargetOs::Uefi)
    }

    pub fn is_uefi(self) -> bool {
        self.os == TargetOs::Uefi
    }

    pub fn exe_suffix(self) -> &'static str {
        if self.is_wasm() {
            ".wasm"
        } else if self.is_uefi() {
            ".efi"
        } else if self.is_windows() {
            ".exe"
        } else {
            ""
        }
    }

    pub fn obj_ext(self) -> &'static str {
        if self.is_windows() || self.is_uefi() {
            "obj"
        } else {
            "o"
        }
    }

    pub fn llvm_triple(self) -> &'static str {
        match self.triple {
            "riscv64gc-unknown-none-elf" => "riscv64-unknown-none-elf",
            // Clang < 19 maps unknown-uefi to ELF mangling in the frontend while
            // the x86 backend expects COFF (m:w); x86_64-unknown-windows emits
            // identical Win64 PE/COFF objects across LLVM 15 through 21+.
            "x86_64-unknown-uefi" => "x86_64-unknown-windows",
            other => other,
        }
    }

    pub fn rid(self) -> &'static str {
        match (self.os, self.arch) {
            (TargetOs::Linux, TargetArch::X86_64SysV) => "linux-x64",
            (TargetOs::Linux, TargetArch::AArch64) => "linux-arm64",
            (TargetOs::MacOs, TargetArch::X86_64SysV) => "osx-x64",
            (TargetOs::MacOs, TargetArch::AArch64) => "osx-arm64",
            (TargetOs::Windows, TargetArch::X86_64Win64) => "win-x64",
            (TargetOs::Windows, TargetArch::AArch64Win64) => "win-arm64",
            (TargetOs::Wasm, _) => "browser-wasm",
            (TargetOs::Wasi, _) => "wasi-wasm",
            (TargetOs::Ios, _) => "ios-arm64",
            (TargetOs::Android, _) => "android-arm64",
            _ => self.triple,
        }
    }

    pub fn os_code(self) -> i32 {
        match self.os {
            TargetOs::Windows => 0,
            TargetOs::Linux => 1,
            TargetOs::MacOs => 2,
            TargetOs::Ios => 3,
            TargetOs::Android => 4,
            TargetOs::Wasm => 5,
            TargetOs::Wasi => 6,
            TargetOs::None => 7,
            TargetOs::Uefi => 8,
        }
    }

    // Matches System.Runtime.InteropServices.Architecture enum discriminants.
    pub fn arch_code(self) -> i32 {
        match self.arch {
            TargetArch::X86_64SysV | TargetArch::X86_64Win64 => 1,
            TargetArch::AArch64 | TargetArch::AArch64Win64 => 3,
            TargetArch::Wasm32 => 4,
            TargetArch::RiscV64 => 9,
        }
    }

    pub fn preproc_symbols(self, profile: crate::ast::MemoryProfile) -> Vec<&'static str> {
        let mut out = vec!["CSHARPX"];
        match self.os {
            TargetOs::Windows => out.push("WINDOWS"),
            TargetOs::Linux => out.extend_from_slice(&["LINUX", "UNIX", "POSIX"]),
            TargetOs::MacOs => out.extend_from_slice(&["MACOS", "OSX", "UNIX", "POSIX"]),
            TargetOs::Ios => out.extend_from_slice(&["IOS", "UNIX", "POSIX"]),
            TargetOs::Android => out.extend_from_slice(&["ANDROID", "LINUX", "UNIX", "POSIX"]),
            TargetOs::Wasm => out.push("WASM"),
            TargetOs::Wasi => out.extend_from_slice(&["WASI", "WASM"]),
            TargetOs::None => out.push("BARE_METAL"),
            TargetOs::Uefi => out.extend_from_slice(&["UEFI", "BARE_METAL"]),
        }
        match self.arch {
            TargetArch::X86_64SysV | TargetArch::X86_64Win64 => {
                out.extend_from_slice(&["X64", "X86_64"]);
            }
            TargetArch::AArch64 | TargetArch::AArch64Win64 => {
                out.extend_from_slice(&["ARM64", "AARCH64"]);
            }
            TargetArch::Wasm32 => out.push("WASM32"),
            TargetArch::RiscV64 => out.push("RISCV64"),
        }
        match profile {
            crate::ast::MemoryProfile::Managed => out.push("MANAGED"),
            crate::ast::MemoryProfile::Hybrid => out.push("HYBRID"),
            crate::ast::MemoryProfile::Freestanding => {
                out.extend_from_slice(&["FREESTANDING", "NO_GC"]);
            }
            crate::ast::MemoryProfile::Kernel => {
                out.extend_from_slice(&["KERNEL", "FREESTANDING", "NO_GC", "BARE_METAL"]);
            }
        }
        out
    }
}
