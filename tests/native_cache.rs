//! Exercise the real driver across independent compiler processes.
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::tempdir;

fn run(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_csxx"));
    command
        .current_dir(root)
        .arg("run")
        .env("CSXX_CACHE_DIR", root.join("cache"))
        .env_remove("CSXX_NO_CACHE")
        .env("CSXX_BUILD_TRACE", "1");
    command
}

fn success(command: &mut Command, stdout: &str) -> Output {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        stdout
    );
    output
}

fn traced(result: &Output, stage: &str, status: &str) -> bool {
    String::from_utf8_lossy(&result.stderr)
        .lines()
        .filter_map(|line| line.strip_prefix("csxx-trace "))
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .any(|event| event["stage"] == stage && event["status"] == status)
}

fn app(root: &Path, value: i32) {
    fs::write(root.join("App.csxxproj"), "<Project Sdk=\"CSharpX.Sdk\"/>").unwrap();
    fs::write(
        root.join("Program.csxx"),
        format!("using System;\nConsole.WriteLine({value});\n"),
    )
    .unwrap();
}

fn executable(root: &Path) -> PathBuf {
    root.join("bin/Release")
        .join(format!("App{}", env::consts::EXE_SUFFIX))
}

#[test]
fn profiles_reuse_only_matching_objects_and_repair_damaged_outputs() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    app(dir, 41);
    let cold = success(run(dir).arg("--release"), "41\n");
    let warm = success(run(dir).arg("--release"), "41\n");
    for stage in ["object", "runtime"] {
        assert!(traced(&cold, stage, "miss"), "{cold:?}");
        assert!(traced(&warm, stage, "hit"), "{warm:?}");
    }
    // Linkers without dependency reporting intentionally relink.
    if traced(&cold, "link", "miss") {
        assert!(traced(&warm, "link", "hit"), "{warm:?}");
    }
    let exe = executable(dir);
    fs::write(&exe, b"not an executable").unwrap();
    let recovered = success(run(dir).arg("--release"), "41\n");
    assert!(!traced(&recovered, "link", "hit"));
    for stage in ["runtime", "object"] {
        let path = fs::read_dir(dir.join("cache").join(stage))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(path, b"truncated").unwrap();
    }
    let repaired = success(run(dir).arg("--release"), "41\n");
    for stage in ["runtime", "object"] {
        assert!(traced(&repaired, stage, "corrupt"));
        assert!(traced(&repaired, stage, "miss"));
    }
    app(dir, 42);
    let changed = success(run(dir).arg("--release"), "42\n");
    assert!(traced(&changed, "runtime", "hit"));
    assert!(traced(&changed, "object", "miss"));
    assert!(!traced(&changed, "link", "hit"));
    let debug = success(&mut run(dir), "42\n");
    assert!(traced(&debug, "runtime", "miss"));
    assert!(traced(&debug, "object", "miss"));
    let off = success(run(dir).args(["--no-cache", "--release"]), "42\n");
    for stage in ["runtime", "object", "link"] {
        assert!(traced(&off, stage, "disabled"));
    }
}

#[cfg(unix)]
#[test]
fn reprocess_the_header_graph_even_when_source_and_search_path_do_not_change() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    app(dir, 1);
    let header = dir.join("time.h");
    let command = || {
        let mut command = run(dir);
        command.env("CPATH", dir);
        command
    };
    success(&mut command(), "1\n");
    fs::write(&header, "#include_next <time.h>\n#define CSXX_PREFIX 1\n").unwrap();
    let shadowed = success(&mut command(), "1\n");
    assert!(traced(&shadowed, "runtime", "miss"));
    let warm = success(&mut command(), "1\n");
    assert!(traced(&warm, "runtime", "hit"));
    fs::write(&header, "#include_next <time.h>\n#define CSXX_PREFIX 2\n").unwrap();
    let edited = success(&mut command(), "1\n");
    assert!(traced(&edited, "runtime", "miss"));
    assert!(traced(&edited, "object", "hit"));
    // Reproduce a libc field alias on any host. Retaining the macro in
    // the compilation input would turn "fields.callback" into
    // "fields.fields.callback" on the second pass.
    fs::write(
        &header,
        r#"#include_next <time.h>
#ifndef CSXX_ALIAS_TEST
#define CSXX_ALIAS_TEST
struct AliasProbe { struct { int csxx_callback; } fields; };
#define csxx_callback fields.csxx_callback
int read_alias(struct AliasProbe *p) { return p->csxx_callback; }
#endif
"#,
    )
    .unwrap();
    let alias = success(&mut command(), "1\n");
    assert!(traced(&alias, "runtime", "miss"));
    let warm = success(&mut command(), "1\n");
    assert!(traced(&warm, "runtime", "hit"));
    fs::write(&header, "#error invalid runtime header\n").unwrap();
    let bad = command().output().unwrap();
    assert!(!bad.status.success() && bad.stdout.is_empty());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("invalid runtime header"));
}

#[cfg(target_os = "macos")]
#[test]
fn missing_debug_symbols_force_relink() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    app(dir, 4);
    success(&mut run(dir), "4\n");
    let symbols = dir.join("bin/Debug/App.dSYM/Contents/Resources/DWARF/App");
    fs::write(&symbols, b"").unwrap();
    let result = success(&mut run(dir), "4\n");
    assert!(!traced(&result, "link", "hit"));
    assert!(fs::metadata(symbols).unwrap().len() > 0);
}

#[test]
fn concurrent_projects_publish_shared_objects_atomically() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    for name in ["One", "Two"] {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        app(&dir, 19);
    }
    std::thread::scope(|scope| {
        for name in ["One", "Two"] {
            scope.spawn(move || success(run(root).args(["--release", name]), "19\n"));
        }
    });
    for name in ["One", "Two"] {
        let warm = success(run(root).args(["--release", name]), "19\n");
        for stage in ["runtime", "object"] {
            assert!(traced(&warm, stage, "hit"), "{warm:?}");
            assert!(!traced(&warm, stage, "corrupt"));
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn gpu_manifests_track_headers_driver_artifacts_and_source_separately() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("source dir");
    fs::create_dir(&dir).unwrap();
    app(&dir, 1);
    let kernels = dir.join("Kernels.csxx");
    fs::write(
        &kernels,
        "static class Kernels { public static void Once() {} }",
    )
    .unwrap();
    let header = dir.join("probe header.h");
    fs::write(&header, "// revision 1").unwrap();
    let wrapper = dir.join("my compiler");
    let script = "#!/bin/sh\nexec clang++ -include 'probe header.h' \"$@\"\n";
    fs::write(&wrapper, script).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let build = |disabled, text: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csxx"));
        cmd.current_dir(&dir)
            .args(["gpu", "run", ".", "--backend", "cpu", "--release"])
            .env("CSXX_CACHE_DIR", dir.join("cache"))
            .env("CSXX_CXX", &wrapper)
            .env_remove("CSXX_NO_CACHE")
            .env("CSXX_BUILD_TRACE", "1");
        if disabled {
            cmd.arg("--no-cache");
        }
        success(&mut cmd, text)
    };
    let cold = build(false, "1\n");
    assert!(traced(&cold, "gpu-device", "miss"), "{cold:?}");
    let warm = build(false, "1\n");
    for stage in ["gpu-device", "frontend", "object"] {
        assert!(traced(&warm, stage, "hit"), "{stage}: {warm:?}");
    }
    let generated = dir.join("obj/Release/gpu/cpu");
    // Do not read or overwrite a file planted at the virtual binding path.
    fs::create_dir_all(&generated).unwrap();
    fs::write(generated.join("Bindings.csxx"), "broken").unwrap();
    app(&dir, 2);
    let host = build(false, "2\n");
    assert!(traced(&host, "gpu-device", "hit") && traced(&host, "frontend", "miss"));
    assert_eq!(
        fs::read_to_string(generated.join("Bindings.csxx")).unwrap(),
        "broken"
    );
    fs::write(&header, "// revision two").unwrap();
    assert!(traced(&build(false, "2\n"), "gpu-device", "miss"));
    fs::write(&wrapper, format!("{script}# updated driver\n")).unwrap();
    assert!(traced(&build(false, "2\n"), "gpu-device", "miss"));
    let lib = fs::read_dir(dir.join("bin/Release"))
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("libgpu_cpu_")
        })
        .unwrap();
    fs::write(&lib, "truncated").unwrap();
    assert!(traced(&build(false, "2\n"), "gpu-device", "miss"));
    assert!(fs::metadata(lib).unwrap().len() > 9);
    fs::write(
        &kernels,
        "static class Kernels { public static void Twice() {} }",
    )
    .unwrap();
    assert!(traced(&build(false, "2\n"), "gpu-device", "miss"));
    assert!(traced(&build(true, "2\n"), "gpu-device", "disabled"));
}
