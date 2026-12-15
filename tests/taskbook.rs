//! Run the real application in a private working directory. Each command
//! starts a fresh process so passing these checks requires durable storage.
use std::{
    env::consts::EXE_SUFFIX,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn build(root: &Path, release: bool) -> PathBuf {
    let project = root.join("Source tree");
    fs::create_dir_all(&project).unwrap();
    for entry in
        fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/Taskbook")).unwrap()
    {
        let path = entry.unwrap().path();
        if let Some("csxx" | "csxxproj") = path.extension().and_then(|s| s.to_str()) {
            fs::copy(&path, project.join(path.file_name().unwrap())).unwrap();
        }
    }
    let compiled = Command::new(env!("CARGO_BIN_EXE_csxx"))
        .arg("build")
        .arg(&project)
        .args(release.then_some("--release"))
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    project
        .join(if release { "bin/Release" } else { "bin/Debug" })
        .join(format!("taskbook{EXE_SUFFIX}"))
}

fn invoke(app: &Path, dir: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(app)
        .current_dir(dir)
        .args(args)
        .env("CSXX_GC_STRESS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn shell_and_batch_commands_share_stable_ids_across_restarts() {
    for release in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let app = build(root, release);
        let file = "My tasks \u{2605}.taskbook";
        let run = |args: &[&str]| {
            let args = [&["--file", file][..], args].concat();
            let out = invoke(&app, root, &args, "");
            assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        assert_eq!(run(&["list"]), "No matching tasks.\n");
        assert!(!root.join(file).exists());
        let shell = invoke(
            &app,
            root,
            &["--file", file],
            "add Draft\nadd Plan \u{1f680}\ndone bad\ndone 1\nrename 1 Send *report* & [notes]\nquit\n",
        );
        assert!(shell.status.success(), "{shell:?}");
        assert_eq!(shell.stderr, b"Expected a positive task ID.\n");
        assert_eq!(run(&["find", "\u{1f680}"]), "#2 [ ] Plan \u{1f680}\n");
        assert_eq!(run(&["list", "done"]), "#1 [x] Send *report* & [notes]\n");
        assert_eq!(
            run(&["export"]),
            "# Tasks\n\n- [x] Send \\*report\\* &amp; \\[notes\\]\n- [ ] Plan \u{1f680}\n"
        );
        run(&["archive", "1"]);
        assert_eq!(run(&["stats"]), "1 open, 0 done, 1 archived\n");
        assert!(run(&["list", "archived"]).starts_with("#1 [x] (archived)"));
        assert_eq!(run(&["add", "Third", "task"]), "#3 [ ] Third task\n");
        run(&["restore", "1"]);
        run(&["reopen", "1"]);
        assert_eq!(run(&["stats"]), "3 open, 0 done, 0 archived\n");
        assert!(!root.join("tasks.taskbook").exists());
        assert!(invoke(&app, root, &["--file", file], "").status.success());
    }
}

#[test]
fn malformed_files_and_invalid_commands_cannot_append_records() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let app = build(root, false);
    let file = root.join("tasks.taskbook");
    for bad in [
        "not a journal\n",
        "Taskbook/1\nadd\t1\tcut",
        "Taskbook/1\nadd\t2\tgap\n",
        "Taskbook/1\nadd\t1\tone\nadd\t1\ttwo\n",
        "Taskbook/1\nadd\t1\tone\ndone\t1\t\ndone\t1\t\n",
        "Taskbook/1\nadd\t+1\tbad ID\n",
        "Taskbook/1\ninvalid\t1\t\n",
    ] {
        fs::write(&file, bad).unwrap();
        let out = invoke(&app, root, &["add", "Item"], "");
        assert_eq!(out.status.code(), Some(1), "{bad:?}: {out:?}");
        assert!(!out.stderr.is_empty());
        assert_eq!(fs::read(&file).unwrap(), bad.as_bytes());
    }
    let good = "\u{feff}Taskbook/1\r\nadd\t1\tFirst\r\n";
    fs::write(&file, good).unwrap();
    assert_eq!(invoke(&app, root, &["list"], "").stdout, b"#1 [ ] First\n");
    for args in [
        &["add", " \t "][..],
        &["rename", "1"],
        &["add", "a\tb"],
        &["add", "a\u{2028}b"],
        &["add", "a\nb"],
        &["add", "a\u{1b}b"],
        &["done", "1", "extra"],
        &["rename", "99", "missing"],
        &["done", "2147483648"],
        &["done", "0"],
        &["restore", "1"],
        &["other"],
    ] {
        let out = invoke(&app, root, args, "");
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert_eq!(fs::read(&file).unwrap(), good.as_bytes());
    }
}
