use std::path::Path;
use std::process::{Command, Output};
use std::{env, fs};

fn csxx(directory: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
    cmd.current_dir(directory).args(args);
    cmd
}

fn success(directory: &Path, args: &[&str]) -> Output {
    let output = csxx(directory, args).output().unwrap();
    assert!(output.status.success(), "csxx {args:?}: {output:?}");
    output
}

#[test]
fn new_check_emit_build_and_run() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    success(temp.path(), &["new", "Hello World"]);
    let app = temp.path().join("Hello World");
    success(&app, &["check"]);
    let ir = success(&app, &["emit-ir", "Hello World.csxxproj"]);
    assert!(String::from_utf8_lossy(&ir.stdout).contains("@main("));
    assert!(!app.join("bin").exists());

    let build = success(temp.path(), &["build", "Hello World"]);
    assert!(String::from_utf8_lossy(&build.stderr).contains("Built "));
    assert!(app.join("obj/Debug/Hello World.ll").is_file());
    let binary = app
        .join("bin/Debug/Hello World")
        .with_extension(env::consts::EXE_EXTENSION);
    let hello = b"Hello, CSharpX!\n";
    assert_eq!(Command::new(binary).output()?.stdout, hello);
    let release = success(&app, &["run", "--release"]);
    assert_eq!(release.stdout, hello);
    assert!(!String::from_utf8_lossy(&release.stderr).contains("Built "));
    assert_eq!(fs::read(app.join("obj/Release/Hello World.ll"))?, ir.stdout);
    Ok(())
}

#[test]
fn single_file_rebuild_failure_never_runs_the_old_binary() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    fs::write(
        dir.join("Bad.csxxproj"),
        "<Project Sdk=\"CSharpX.Sdk\">\n<ItemGroup/>\n</Project>",
    )?;
    fs::write(
        dir.join("Single.csxx"),
        "using System;\nConsole.WriteLine(\"old\");\n",
    )?;
    let check = csxx(dir, &["check"]).output()?;
    assert!(!check.status.success());
    assert!(String::from_utf8_lossy(&check.stderr).contains("Bad.csxxproj:2:"));

    let args = ["run", "Single.csxx"];
    assert_eq!(success(dir, &args).stdout, b"old\n");
    let failed = csxx(dir, &args)
        .env("CSXX_CLANG", dir.join("missing-clang"))
        .output()?;
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("CSXX_CLANG"));
    Ok(())
}

#[test]
fn format_check_does_not_modify_the_source() -> std::io::Result<()> {
    let formatter = env::var_os("CSXX_CLANG_FORMAT").unwrap_or_else(|| "clang-format".into());
    if !Command::new(formatter)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let source = dir.join("Program.csxx");
    let unformatted = "using System;\nConsole.WriteLine(   \"hi\"   );\n";
    fs::write(&source, unformatted)?;
    let args = ["fmt", "Program.csxx", "--check"];
    assert!(!csxx(dir, &args).output()?.status.success());
    assert_eq!(fs::read_to_string(&source)?, unformatted);
    success(dir, &["fmt", "Program.csxx"]);
    assert_ne!(fs::read_to_string(&source)?, unformatted);
    success(dir, &args);
    Ok(())
}

#[test]
fn scaffolding_and_linking_a_local_library() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    success(root, &["new", "--lib", "MathKit"]);
    success(root, &["check", "MathKit"]);
    let tests = success(root, &["test", "MathKit"]);
    assert!(String::from_utf8_lossy(&tests.stdout).contains(".TestAdd"));
    success(root, &["new", "App"]);
    fs::write(
        root.join("App/Program.csxx"),
        "System.Console.WriteLine(MathKitLibrary.Add(19, 23));",
    )?;
    assert!(!csxx(root, &["check", "App"]).output()?.status.success());
    success(
        root,
        &["add", "MathKit/MathKit.csxxproj", "--project", "App"],
    );
    assert_eq!(success(root, &["run", "App"]).stdout, b"42\n");
    let manifest = root.join("App/App.csxxproj");
    let saved = fs::read(&manifest)?;
    assert!(
        !csxx(&root.join("App"), &["add", "../MathKit/MathKit.csxxproj"])
            .output()?
            .status
            .success()
    );
    assert_eq!(fs::read(&manifest)?, saved);
    Ok(())
}

#[test]
fn doctor_reports_native_checks_and_optional_formatter() {
    let temp = tempfile::tempdir().unwrap();
    let output = csxx(temp.path(), &["doctor", "--json"])
        .env("CSXX_CLANG_FORMAT", temp.path().join("no formatter"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["schema"], 1);
    assert_eq!(report["ok"], true);
    assert_eq!(report["csxx"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(report["host"]["arch"], env::consts::ARCH);
    assert_eq!(report["host"]["os"], env::consts::OS);
    assert_eq!(report["clang"]["required"], true);
    assert_eq!(report["clang"]["available"], true);
    assert!(Path::new(report["clang"]["path"].as_str().unwrap()).is_absolute());
    assert!(report["clang"]["version"].is_string());
    assert!(report["clang"]["target"].is_string());
    assert_eq!(report["headers"]["status"], "passed");
    assert_eq!(report["link"]["status"], "passed");
    assert_eq!(report["clang_format"]["required"], false);
    assert_eq!(report["clang_format"]["available"], false);
    assert!(
        report["clang_format"]["error"]
            .as_str()
            .unwrap()
            .contains("CSXX_CLANG_FORMAT")
    );
}

#[test]
fn doctor_reports_missing_compiler_without_blocking_check() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let missing = dir.join("missing clang");
    let output = csxx(dir, &["doctor", "--json"])
        .env("CSXX_CLANG", &missing)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], false);
    assert_eq!(report["clang"]["available"], false);
    assert_eq!(report["clang"]["path"], missing.to_str().unwrap());
    assert!(
        report["clang"]["error"]
            .as_str()
            .unwrap()
            .contains("CSXX_CLANG")
    );
    assert_eq!(report["headers"]["status"], "skipped");
    assert_eq!(report["link"]["status"], "skipped");

    success(dir, &["new", "Hello"]);
    assert!(
        csxx(dir, &["check", "Hello"])
            .env("CSXX_CLANG", missing)
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[cfg(unix)]
#[test]
fn doctor_separates_header_and_link_failures_without_leaking_probe_stdout() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let wrapper = temp.path().join("clang");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
case "$1" in
    --version) printf 'clang version 19\nTarget: test-target\n' ;;
    -fsyntax-only) [ "$FAIL" = link ] && exit 0; echo "missing headers" >&2; exit 1 ;;
    *) echo "missing linker"; exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    for (failure, error) in [("headers", "missing headers"), ("link", "missing linker")] {
        let output = csxx(temp.path(), &["doctor", "--json"])
            .env_remove("CSXX_CLANG")
            .env("PATH", temp.path())
            .env("FAIL", failure)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stderr.is_empty(), "{output:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["clang"]["path"], wrapper.to_str().unwrap());
        assert_eq!(report["clang"]["target"], "test-target");
        assert_eq!(report[failure]["status"], "failed");
        assert!(report[failure]["error"].as_str().unwrap().contains(error));
        if failure == "headers" {
            assert_eq!(report["link"]["status"], "skipped");
        } else {
            assert_eq!(report["headers"]["status"], "passed");
        }
    }
}
