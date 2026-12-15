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
