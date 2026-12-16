//! Keep transaction outcomes deterministic even when worker scheduling varies.
use std::{env::consts::EXE_SUFFIX, fs, process::Command};

fn build_writer() -> tempfile::TempDir {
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
    tmp
}

#[test]
fn store_groups_commit_before_reply_and_recover_from_failed_transactions() {
    let tmp = build_writer();
    let root = tmp.path();
    for (workers, stress) in [("1", "0"), ("1", "1"), ("4", "1")] {
        let data = tempfile::tempdir().unwrap();
        let run = Command::new(root.join(format!("bin/Release/Writer{EXE_SUFFIX}")))
            .current_dir(data.path())
            .env("CSXX_WORKERS", workers)
            .env("CSXX_GC_STRESS", stress)
            .env_remove("CSXX_GC_STATS")
            .env_remove("CSXX_SQLITE_TAIL")
            .output()
            .unwrap();
        assert!(
            run.status.success() && run.stderr.is_empty(),
            "workers={workers}, stress={stress}, {run:?}"
        );
        assert_eq!(String::from_utf8(run.stdout).unwrap().trim(), "writer OK");
    }
}

#[test]
fn passive_checkpoint_respects_snapshot_budget_and_task_capacity() {
    let tmp = build_writer();
    let exe = tmp.path().join(format!("bin/Release/Writer{EXE_SUFFIX}"));
    // Each process holds its read snapshot until both writer and maintenance
    // have exited. A rejected maintenance task must not lose any replies.
    for (workers, jobs, count, mode, expected) in [
        ("1", "2", "256", "off", 0),
        ("1", "1", "256", "on", 0),
        ("4", "2", "255", "on", 0),
        ("1", "2", "256", "on", 1),
        ("4", "2", "256", "on", 1),
    ] {
        let data = tempfile::tempdir().unwrap();
        let run = Command::new(&exe)
            .current_dir(data.path())
            .args([count, mode])
            .env("CSXX_WORKERS", workers)
            .env("CSXX_MAX_JOBS", jobs)
            .env("CSXX_GC_STRESS", "1")
            .env("CSXX_SQLITE_TAIL", "1")
            .env_remove("CSXX_GC_STATS")
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        let stderr = String::from_utf8(run.stderr).unwrap();
        let trace: serde_json::Value =
            serde_json::from_str(stderr.strip_prefix("CSharpX SQLite: ").unwrap()).unwrap();
        let groups = &trace["groups"];
        assert_eq!(groups["commit"]["calls"], count.parse::<u64>().unwrap() + 2);
        assert_eq!(
            groups["checkpoint"]["calls"].as_u64().unwrap_or(0),
            expected,
            "workers={workers} jobs={jobs} count={count} mode={mode}"
        );
    }
}
