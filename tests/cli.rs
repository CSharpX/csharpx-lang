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
    assert!(report["hint"].is_null());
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
    assert!(report["hint"].as_str().unwrap().contains("CSXX_CLANG"));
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

    let plain = csxx(dir, &["doctor"])
        .env("CSXX_CLANG", &missing)
        .output()
        .unwrap();
    assert_eq!(plain.status.code(), Some(1));
    let help = String::from_utf8_lossy(&plain.stdout);
    assert!(help.contains("unset it"));
    assert!(help.contains("csxx check"));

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
    // Keep the executable read-only throughout the parallel test run.
    // A child spawned while another test is creating a wrapper may still
    // have a writable descriptor when Linux tries to execute that wrapper.
    let temp = tempfile::tempdir().unwrap();
    let wrapper = temp.path().join("clang");
    std::os::unix::fs::symlink(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native/doctor-clang.sh"),
        &wrapper,
    )
    .unwrap();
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
        assert_eq!(report["clang"]["target"], "test-target", "{report}");
        assert_eq!(report[failure]["status"], "failed");
        let hint = report["hint"].as_str().unwrap();
        if cfg!(target_os = "macos") {
            assert!(hint.contains("xcode-select"));
        } else {
            assert!(hint.contains("build-essential"));
        }
        assert!(report[failure]["error"].as_str().unwrap().contains(error));
        if failure == "headers" {
            assert_eq!(report["link"]["status"], "skipped");
        } else {
            assert_eq!(report["headers"]["status"], "passed");
        }
    }
}

#[test]
fn build_reports_the_installed_binary_on_cold_and_warm_builds() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let project = root.join("New Project");
    fs::create_dir(&project)?;
    fs::write(
        project.join("App.csxxproj"),
        r#"<Project Sdk="CSharpX.Sdk">
            <PropertyGroup><AssemblyName>Stock Demo.v2</AssemblyName></PropertyGroup>
        </Project>"#,
    )?;
    fs::write(
        project.join("Program.csxx"),
        "System.Console.WriteLine(42);",
    )?;

    let output = csxx(root, &["build", "New Project", "--release", "--json"])
        .env("CSXX_BUILD_TRACE", "1")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(report["schema"], 1);
    assert_eq!(report["profile"], "Release");
    let path = Path::new(report["executable"].as_str().unwrap());
    assert!(path.is_absolute());
    assert!(path.ends_with(format!(
        "bin/Release/Stock Demo.v2{}",
        env::consts::EXE_SUFFIX
    )));

    let warm = success(
        &project,
        &["build", "--print-path", "--release", "App.csxxproj"],
    );
    assert_eq!(
        String::from_utf8_lossy(&warm.stdout),
        format!("{}\n", path.display())
    );
    let outside = tempfile::tempdir()?;
    let standalone = Command::new(path)
        .current_dir(outside.path())
        .env("CSXX_CLANG", outside.path().join("missing"))
        .output()?;
    assert!(standalone.status.success(), "{standalone:?}");
    assert_eq!(standalone.stdout, b"42\n");

    let debug = success(&project, &["build", "Program.csxx", "--json", "--no-cache"]);
    let report: serde_json::Value = serde_json::from_slice(&debug.stdout)?;
    assert_eq!(report["profile"], "Debug");
    let path = Path::new(report["executable"].as_str().unwrap());
    assert!(path.is_file() && path.is_absolute());
    assert!(path.ends_with(format!("bin/Debug/Program{}", env::consts::EXE_SUFFIX)));
    Ok(())
}

#[test]
fn failed_build_reports_never_return_stale_paths() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    success(root, &["new", "Hello"]);
    let built = success(root, &["build", "Hello", "--print-path"]);
    let path = String::from_utf8(built.stdout).unwrap();
    let path = Path::new(path.trim_end());
    assert!(path.is_file());
    for flags in [
        &["--print-path"][..],
        &["--json"],
        &["--print-path", "--json"],
    ] {
        let result = csxx(root, &["build", "Hello"])
            .args(flags)
            .env("CSXX_CLANG", root.join("missing clang"))
            .output()?;
        assert!(
            !result.status.success() && result.stdout.is_empty(),
            "{result:?}"
        );
        if flags.len() == 1 {
            assert!(String::from_utf8_lossy(&result.stderr).contains("csxx doctor"));
        } else {
            assert_eq!(result.status.code(), Some(2));
        }
    }
    fs::write(root.join("Hello/Program.csxx"), "int n = false;")?;
    let invalid = csxx(root, &["build", "Hello", "--json"]).output()?;
    assert!(
        !invalid.status.success() && invalid.stdout.is_empty(),
        "{invalid:?}"
    );
    assert!(path.is_file());
    Ok(())
}

#[cfg(unix)]
#[test]
fn reports_keep_native_driver_output_on_stderr() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let wrapper = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/native/report-clang.sh");
    let clang = env::var_os("CSXX_CLANG").unwrap_or_else(|| "clang".into());
    success(root, &["new", "App"]);
    for mode in ["--print-path", "--json"] {
        let output = csxx(root, &["build", "App", "--release", mode])
            .env("CSXX_CLANG", &wrapper)
            .env("REAL_CLANG", &clang)
            .env_remove("CSXX_TEST_FAIL_DRIVER")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("driver message"));
        let path = if mode == "--json" {
            let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
            report["executable"].as_str().unwrap().to_owned()
        } else {
            String::from_utf8_lossy(&output.stdout)
                .trim_end()
                .to_owned()
        };
        assert!(Path::new(&path).is_file());
    }
    let failed = csxx(root, &["build", "App", "--release", "--json"])
        .env("CSXX_CLANG", &wrapper)
        .env("REAL_CLANG", &clang)
        .env("CSXX_TEST_FAIL_DRIVER", "1")
        .output()?;
    assert!(
        !failed.status.success() && failed.stdout.is_empty(),
        "{failed:?}"
    );
    let diagnostics = String::from_utf8_lossy(&failed.stderr);
    assert!(diagnostics.contains("driver message") && diagnostics.contains("csxx doctor"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn json_escapes_line_breaks_that_cannot_fit_in_a_path_record() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let folder = root.path().join("quoted \"parent\"\nfolder");
    fs::create_dir(&folder)?;
    success(&folder, &["new", "Hello"]);
    let result = success(&folder, &["build", "Hello", "--release", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    let path = report["executable"].as_str().unwrap();
    assert!(path.contains('\n') && Path::new(path).is_file());
    let failed = csxx(&folder, &["build", "Hello", "--release", "--print-path"]).output()?;
    assert!(!failed.status.success() && failed.stdout.is_empty());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("--json"));
    Ok(())
}
