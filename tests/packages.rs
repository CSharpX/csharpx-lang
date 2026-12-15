//! Package commands pin exact bytes and never download during check or build.
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(dir: &Path, args: &[&str], success: bool) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.success(), success, "{args:?}: {out:?}");
    out
}

#[test]
fn pack_add_verify_restore_and_run_offline() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    run(dir, &["new", "App"], true);
    run(dir, &["new", "--lib", "Kit"], true);
    let pack = [
        "pack",
        "Kit",
        "--version",
        "1.2.3",
        "--output",
        "pkg & files",
    ];
    let packed = run(dir, &pack, true);
    assert_eq!(run(dir, &pack, true).stdout, packed.stdout);
    let package = "pkg & files/Kit.1.2.3.csxxpkg";
    let pin = format!("{:x}", Sha256::digest(fs::read(dir.join(package))?));
    let project = dir.join("App/App.csxxproj");
    let original = fs::read(&project)?;
    run(
        dir,
        &[
            "add",
            package,
            "--project",
            "App",
            "--sha256",
            &"F".repeat(64),
        ],
        false,
    );
    assert_eq!(fs::read(&project)?, original);
    let add = ["add", package, "--project", "App"];
    run(dir, &add, true);
    let pinned = fs::read_to_string(&project)?;
    assert!(pinned.contains(&pin) && pinned.contains("../pkg &amp; files/Kit.1.2.3.csxxpkg"));
    run(dir, &add, false);
    assert_eq!(fs::read_to_string(&project)?, pinned);
    fs::write(
        dir.join("App/Program.csxx"),
        "System.Console.WriteLine(KitLibrary.Add(41,1));",
    )?;
    fs::write(dir.join("Kit/Library.csxx"), "public class Replacement {}")?;
    run(dir, &pack, false);
    fs::rename(dir.join(package), dir.join("original"))?;
    assert_eq!(run(dir, &["run", "App"], true).stdout, b"42\n");
    let cache = dir.join("App/obj/packages").join(&pin);
    fs::rename(&cache, dir.join("old"))?;
    let missing = run(dir, &["check", "App"], false);
    assert!(String::from_utf8_lossy(&missing.stderr).contains("csxx restore"));
    fs::write(dir.join(package), "changed")?;
    let changed = run(dir, &["restore", "App"], false);
    assert!(String::from_utf8_lossy(&changed.stderr).contains("SHA-256 mismatch"));
    assert!(!cache.exists());
    fs::copy(dir.join("original"), dir.join(package))?;
    run(dir, &["restore", "App"], true);
    run(dir, &["check", "App"], true);
    fs::write(cache.join("Library.csxx"), "public class Other {}")?;
    let fail = run(dir, &["check", "App"], false);
    assert!(String::from_utf8_lossy(&fail.stderr).contains("modified package source"));
    Ok(())
}

#[test]
fn insecure_urls_and_missing_hashes_are_rejected_before_download() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    run(dir, &["new", "App"], true);
    for source in [
        "http://example.invalid/Foo.csxxpkg",
        "https://example.invalid/Foo.csxxpkg",
        "https://user@example.invalid/Foo.csxxpkg",
        "https://example.invalid/Foo.csxxpkg?token=123",
    ] {
        let out = run(dir, &["add", source, "--project", "App"], false);
        assert!(!String::from_utf8_lossy(&out.stderr).contains("curl"));
        assert!(!dir.join("App/obj").exists());
    }
}

#[test]
fn portable_package_example_is_reproducible_and_executable() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let lib = root.join("Catalog/Collections");
    run(
        dir,
        &[
            "pack",
            lib.to_str().unwrap(),
            "--version",
            "1.0.0",
            "--output",
            ".",
        ],
        true,
    );
    let artifact = "Demo.Collections.1.0.0.csxxpkg";
    assert_eq!(
        fs::read(dir.join(artifact)).unwrap(),
        fs::read(root.join("Packages").join(artifact)).unwrap()
    );
    run(dir, &["new", "Consumer"], true);
    run(dir, &["add", artifact, "--project", "Consumer"], true);
    fs::copy(
        root.join("Catalog/Program.csxx"),
        dir.join("Consumer/Program.csxx"),
    )
    .unwrap();
    assert_eq!(
        run(dir, &["run", "Consumer", "--release"], true).stdout,
        b"tea = 3\ncoffee = 5\nTotal = 8\n"
    );
}
