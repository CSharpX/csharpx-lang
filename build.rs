//! Include the actual compiler sources in the cache format ID. A local
//! rebuild can change code generation without changing the SDK version.
use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, process::Command};

fn hash(path: &Path, state: &mut Sha256) {
    if path.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(path)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for child in entries {
            if !child.is_symlink() {
                hash(&child, state);
            }
        }
    } else {
        println!("cargo:rerun-if-changed={}", path.display());
        state.update(path.as_os_str().as_encoded_bytes());
        state.update([0]);
        state.update(Sha256::digest(fs::read(path).unwrap()));
    }
}

fn main() {
    // Recursive compiler passes can exceed the default MSVC stack reserve
    // in debug builds. Scope the 8 MiB reserve to the compiler executable.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bin=csxx=/STACK:8388608");
    }

    let mut state = Sha256::new();
    for path in [
        "Cargo.toml",
        "Cargo.lock",
        "build.rs",
        "src",
        "stdlib",
        "runtime",
    ] {
        println!("cargo:rerun-if-changed={path}");
        hash(Path::new(path), &mut state);
    }
    for var in ["TARGET", "PROFILE", "CARGO_ENCODED_RUSTFLAGS"] {
        state.update(env::var(var).unwrap_or_default());
        state.update([0]);
    }
    state.update(
        Command::new(env::var_os("RUSTC").unwrap())
            .arg("-vV")
            .output()
            .unwrap()
            .stdout,
    );
    println!("cargo:rustc-env=CSXX_CACHE_ABI={:x}", state.finalize());
}
