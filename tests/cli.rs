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
    let hello = b"Hello, World!\n";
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
fn relative_output_reports_can_be_launched_from_another_directory() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let outside = tempfile::tempdir()?;
    success(root, &["new", "Hello"]);
    for action in ["build", "publish"] {
        let dir = format!("outputs/{action} 目录");
        let result = success(root, &[action, "Hello", "-o", &dir, "--json"]);
        let report: serde_json::Value = serde_json::from_slice(&result.stdout)?;
        let path = Path::new(report["executable"].as_str().unwrap());
        assert!(path.is_absolute(), "{action}: {report}");
        assert_eq!(
            path.parent().unwrap().canonicalize()?,
            root.join(&dir).canonicalize()?
        );
        if action == "publish" {
            let output = Path::new(report["output"].as_str().unwrap());
            assert_eq!(path.parent(), Some(output));
        }
        let printed = success(root, &[action, "Hello", "--output", &dir, "--print-path"]);
        assert_eq!(
            String::from_utf8_lossy(&printed.stdout),
            format!("{}\n", path.display())
        );
        let launched = Command::new(path).current_dir(outside.path()).output()?;
        assert!(launched.status.success(), "{launched:?}");
        assert_eq!(launched.stdout, b"Hello, World!\n");
    }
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

#[test]
fn dotnet_style_new_templates_implicit_usings_global_usings_and_top_level_functions()
-> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();

    // 1. `csxx new list`
    let list = success(root, &["new", "list"]);
    let list_text = String::from_utf8_lossy(&list.stdout);
    assert!(list_text.contains("console") && list_text.contains("classlib"));

    // 2. `csxx new console` in current directory -> exact C# `Console.WriteLine("Hello, World!");`
    let in_place = root.join("InPlaceApp");
    fs::create_dir(&in_place)?;
    success(&in_place, &["new", "console"]);
    assert_eq!(
        fs::read_to_string(in_place.join("Program.csxx"))?,
        "Console.WriteLine(\"Hello, World!\");\n"
    );
    assert!(!csxx(&in_place, &[]).output()?.status.success());
    assert_eq!(success(&in_place, &["run"]).stdout, b"Hello, World!\n");

    // 3. `csxx new console --use-program-main -o MainApp -n Custom.Cli`
    success(
        root,
        &[
            "new",
            "console",
            "--use-program-main",
            "-o",
            "MainApp",
            "-n",
            "Custom.Cli",
        ],
    );
    let main_src = fs::read_to_string(root.join("MainApp/Program.csxx"))?;
    assert!(main_src.contains("namespace Custom_Cli;"));
    assert!(main_src.contains("static void Main(string[] args)"));
    assert!(main_src.contains("Console.WriteLine(\"Hello, World!\");"));
    assert_eq!(
        success(root, &["run", "--project", "MainApp", "-c", "Release"]).stdout,
        b"Hello, World!\n"
    );

    // 4. `<ImplicitUsings>`, `global using`, and top-level helper functions (sync, static, async, generic, LINQ)
    fs::write(
        in_place.join("Globals.csxx"),
        "global using System.Text;\n\npublic record Banner(string Text);\n",
    )?;
    fs::write(
        in_place.join("Program.csxx"),
        r#"int[] items = [1, 2, 3, 4];
int sum = items.Where(IsEven).Select(Double).Sum();
var sb = new StringBuilder();
sb.Append(Identity(new Banner("Top")).Text);
sb.Append(':');
sb.Append(await ComputeAsync(sum));
Console.WriteLine(sb.ToString());

bool IsEven(int n) => n % 2 == 0;
static int Double(int n) => n * 2;
T Identity<T>(T value) => value;
async Task<int> ComputeAsync(int baseVal)
{
    await Task.Delay(1);
    return baseVal + 30;
}
"#,
    )?;
    assert_eq!(success(&in_place, &["run"]).stdout, b"Top:42\n");

    // 5. Top-level function capturing a top-level variable produces a clear diagnostic.
    fs::write(
        in_place.join("Program.csxx"),
        "int factor = 3;\nConsole.WriteLine(Scale(7));\nint Scale(int x) => x * factor;\n",
    )?;
    let bad = csxx(&in_place, &["check"]).output()?;
    assert!(!bad.status.success());
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(
        err.contains("cannot capture top-level variable 'factor'"),
        "{err}"
    );
    Ok(())
}

#[test]
fn dotnet_style_add_publish_and_watch_commands() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();

    // 1. `csxx new classlib -o CalcKit` + `csxx add CalcApp reference CalcKit/CalcKit.csxxproj`
    success(root, &["new", "classlib", "-o", "CalcKit"]);
    success(root, &["new", "console", "-o", "CalcApp"]);
    success(
        root,
        &["add", "CalcApp", "reference", "CalcKit/CalcKit.csxxproj"],
    );
    fs::write(
        root.join("CalcApp/Program.csxx"),
        "Console.WriteLine(CalcKitLibrary.Add(20, 22));\n",
    )?;

    // 2. `csxx pack` + `csxx add package`
    success(
        root,
        &["pack", "CalcKit", "--version", "1.0.0", "-o", "pkgs"],
    );
    success(root, &["new", "console", "-o", "PkgConsumer"]);
    success(
        &root.join("PkgConsumer"),
        &["add", "package", "../pkgs/CalcKit.1.0.0.csxxpkg"],
    );
    fs::write(
        root.join("PkgConsumer/Program.csxx"),
        "Console.WriteLine(CalcKitLibrary.Add(40, 2));\n",
    )?;
    assert_eq!(
        success(root, &["run", "--project", "PkgConsumer"]).stdout,
        b"42\n"
    );

    // 3. `csxx publish` (default Release + custom -o + --json)
    let pub_dir = root.join("deploy");
    let pub_out = success(
        root,
        &[
            "publish",
            "CalcApp",
            "-o",
            pub_dir.to_str().unwrap(),
            "--json",
        ],
    );
    let report: serde_json::Value = serde_json::from_slice(&pub_out.stdout)?;
    assert_eq!(report["profile"], "Release");
    let published_exe = Path::new(report["executable"].as_str().unwrap());
    assert!(published_exe.is_file());
    assert_eq!(Command::new(published_exe).output()?.stdout, b"42\n");

    // 4. `csxx watch` (`check`, `test`, `run` with `--max-runs 1`, and live reload with `--max-runs 2`)
    success(
        root,
        &[
            "watch",
            "check",
            "CalcApp",
            "--max-runs",
            "1",
            "--poll-ms",
            "20",
        ],
    );
    success(
        root,
        &[
            "watch",
            "test",
            "CalcKit",
            "--max-runs",
            "1",
            "--poll-ms",
            "20",
        ],
    );
    let watched_one = success(
        root,
        &[
            "watch",
            "run",
            "CalcApp",
            "--max-runs",
            "1",
            "--poll-ms",
            "20",
        ],
    );
    assert_eq!(watched_one.stdout, b"42\n");

    let program_path = root.join("CalcApp/Program.csxx");
    let mut watcher = csxx(
        root,
        &["watch", "CalcApp", "--max-runs", "2", "--poll-ms", "25"],
    )
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()?;
    let mut stdout_reader = std::io::BufReader::new(watcher.stdout.take().unwrap());
    let mut first_line = String::new();
    std::io::BufRead::read_line(&mut stdout_reader, &mut first_line)?;
    assert_eq!(first_line.trim_end_matches(['\r', '\n']), "42");
    // Exercise non-atomic truncate-then-write editor saves across poll intervals.
    fs::write(&program_path, "")?;
    std::thread::sleep(std::time::Duration::from_millis(10));
    fs::write(
        &program_path,
        "Console.WriteLine(CalcKitLibrary.Add(50, 50));\n",
    )?;
    let mut rest_stdout = String::new();
    std::io::Read::read_to_string(&mut stdout_reader, &mut rest_stdout)?;
    let finished = watcher.wait_with_output()?;
    assert!(
        finished.status.success(),
        "status={:?} rest_stdout={rest_stdout:?} stderr={:?}",
        finished.status,
        String::from_utf8_lossy(&finished.stderr)
    );
    assert_eq!(rest_stdout.trim_end_matches(['\r', '\n']), "100");

    // 5. `csxx clean` (profile-scoped clean, full project clean, and `--cache` / `--all`)
    let cache_dir = root.join("isolated-cache");
    let built_debug = csxx(root, &["build", "CalcApp"])
        .env("CSXX_CACHE_DIR", &cache_dir)
        .env_remove("CSXX_NO_CACHE")
        .output()?;
    assert!(built_debug.status.success(), "{built_debug:?}");
    let built_rel = csxx(root, &["build", "CalcApp", "--release"])
        .env("CSXX_CACHE_DIR", &cache_dir)
        .env_remove("CSXX_NO_CACHE")
        .output()?;
    assert!(built_rel.status.success(), "{built_rel:?}");
    let calc_dir = root.join("CalcApp");
    assert!(calc_dir.join("bin/Debug").is_dir());
    assert!(calc_dir.join("bin/Release").is_dir());
    assert!(cache_dir.join(".abi").is_file());

    // Selective `-c Release` clean preserves `bin/Debug`.
    success(root, &["clean", "CalcApp", "-c", "Release"]);
    assert!(!calc_dir.join("bin/Release").exists());
    assert!(calc_dir.join("bin/Debug").is_dir());

    // Full `csxx clean` removes remaining `bin` and `obj`.
    let clean_json = success(root, &["clean", "CalcApp", "--json"]);
    let clean_report: serde_json::Value = serde_json::from_slice(&clean_json.stdout)?;
    assert_eq!(clean_report["project"], "CalcApp");
    assert!(clean_report["removed_files"].as_u64().unwrap() >= 1);
    assert!(!calc_dir.join("bin").exists());
    assert!(!calc_dir.join("obj").exists());

    // `csxx clean --cache` works from an empty non-project directory and wipes the build cache.
    let empty_dir = root.join("no-project-here");
    fs::create_dir_all(&empty_dir)?;
    let cache_clean = csxx(&empty_dir, &["clean", "--cache", "--json"])
        .env("CSXX_CACHE_DIR", &cache_dir)
        .output()?;
    assert!(cache_clean.status.success(), "{cache_clean:?}");
    let cache_report: serde_json::Value = serde_json::from_slice(&cache_clean.stdout)?;
    assert!(cache_report["cache"]["removed_files"].as_u64().unwrap() >= 1);
    assert!(!cache_dir.exists());
    Ok(())
}
