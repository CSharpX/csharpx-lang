//! Keep transaction outcomes deterministic even when worker scheduling varies.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

#[test]
fn store_groups_commit_before_reply_and_recover_from_failed_transactions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (file, source) in [
        ("Writer.csxxproj", r#"<Project Sdk="CSharpX.Sdk" />"#),
        ("Program.csxx", include_str!("native/store_writer.csxx")),
        (
            "Notes.csxx",
            include_str!("../examples/StoreApi/Notes.csxx"),
        ),
        (
            "RouteResult.csxx",
            include_str!("../examples/CSharpX.Routing/RouteResult.csxx"),
        ),
    ] {
        fs::write(root.join(file), source).unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .current_dir(root)
        .args(["build", ".", "--release"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    for (workers, stress) in [("1", "0"), ("1", "1"), ("4", "1")] {
        let data = tempfile::tempdir().unwrap();
        let run = Command::new(root.join(format!("bin/Release/Writer{EXE_SUFFIX}")))
            .current_dir(data.path())
            .env("CSXX_WORKERS", workers)
            .env("CSXX_GC_STRESS", stress)
            .env_remove("CSXX_GC_STATS")
            .output()
            .unwrap();
        assert!(
            run.status.success() && run.stderr.is_empty(),
            "workers={workers}, stress={stress}, {run:?}"
        );
        assert_eq!(String::from_utf8(run.stdout).unwrap().trim(), "writer OK");
    }
}
