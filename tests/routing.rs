//! Install the routing library as a source package and use it with one worker.
use std::{fs, path::Path, process::Command};

#[test]
fn packaged_routes_dispatch_and_isolate_handler_faults() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let lib = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/CSharpX.Routing");
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_csxx"))
            .current_dir(root)
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_WORKERS", "1")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
    };
    run(&[
        "pack",
        lib.to_str().unwrap(),
        "--version",
        env!("CARGO_PKG_VERSION"),
        "--output",
        ".",
    ]);
    run(&["new", "App"]);
    run(&[
        "add",
        concat!("CSharpX.Routing.", env!("CARGO_PKG_VERSION"), ".csxxpkg"),
        "--project",
        "App",
    ]);
    fs::write(
        root.join("App/Program.csxx"),
        include_str!("native/routing.csxx"),
    )
    .unwrap();
    assert_eq!(run(&["run", "App"]), "dispatch\nisolated\n");
    assert_eq!(run(&["run", "App", "--release"]), "dispatch\nisolated\n");
}
