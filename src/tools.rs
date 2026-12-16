//! The compiler emits textual LLVM IR. Only the final native build needs Clang.
use crate::project::Project;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};
use tempfile::{NamedTempFile, tempdir, tempdir_in};

const MINGW_CLANG: &str = "x86_64-w64-mingw32-clang.exe";

// The Windows installer can place a private LLVM-MinGW next to the SDK's
// bin directory. Only look relative to the installed compiler, never the project.
fn sdk_tool(exe: &Path, name: &str) -> Option<PathBuf> {
    let bin = exe.parent()?;
    if bin.file_name()? != "bin" {
        return None;
    }
    let path = bin.parent()?.join("toolchain/bin").join(match name {
        "clang" => MINGW_CLANG,
        "clang-format" => "clang-format.exe",
        _ => return None,
    });
    path.is_file().then_some(path)
}

fn tool(variable: &str, default: &str) -> Command {
    if let Some(path) = env::var_os(variable) {
        return Command::new(path);
    }
    if cfg!(all(windows, target_arch = "x86_64"))
        && let Some(path) = env::current_exe()
            .ok()
            .and_then(|exe| sdk_tool(&exe, default))
    {
        return Command::new(path);
    }
    Command::new(default)
}

#[derive(Clone, Copy, Default)]
pub struct Runtime {
    pub sqlite: bool,
    pub streams: bool,
    pub listener: bool,
    pub http: bool,
    pub json: bool,
    pub tasks: bool,
    pub queue: bool,
    pub channels: bool,
}

fn link(
    ir: &Path,
    output: &Path,
    release: bool,
    sources: &[PathBuf],
    features: Runtime,
    invoke: impl FnOnce(&mut Command) -> Result<()>,
) -> Result<()> {
    // Embed the runtime so a copied csxx executable remains self-contained.
    let mut runtime = NamedTempFile::new_in(output.parent().unwrap())?;
    if !sources.is_empty() {
        // Linked C code may interleave its own stdio reads with Console.
        runtime.write_all(b"#define CSXX_NATIVE_INPUT 1\n")?;
    }
    if features.tasks {
        runtime.write_all(b"#define CSXX_TASKS 1\n#define CSXX_FILES 1\n")?;
    }
    if features.listener {
        runtime.write_all(b"#define CSXX_LISTENER 1\n")?;
    }
    if features.channels {
        runtime.write_all(b"#define CSXX_CHANNELS 1\n")?;
    }
    if features.queue {
        runtime.write_all(b"#define CSXX_QUEUE 1\n")?;
    }
    if features.streams {
        runtime.write_all(b"#define CSXX_STREAMS 1\n")?;
    }
    if features.sqlite {
        runtime.write_all(b"#define CSXX_SQLITE 1\n")?;
    }
    runtime.write_all(include_bytes!("../runtime/csxx.c"))?;
    if features.sqlite {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/sqlite.c"))?;
    }
    if features.streams {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/streams.c"))?;
    }
    if features.listener {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/listener.c"))?;
    }
    if features.tasks {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/tasks.c"))?;
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/groups.c"))?;
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/files.c"))?;
        if features.listener {
            runtime.write_all(b"\n")?;
            runtime.write_all(include_bytes!("../runtime/listener_async.c"))?;
        }
        if features.streams {
            runtime.write_all(b"\n")?;
            runtime.write_all(include_bytes!("../runtime/stream_async.c"))?;
        }
    }
    if features.queue {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/queue.c"))?;
    }
    if features.channels {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/channels.c"))?;
    }
    if features.json {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/json.c"))?;
    }
    if features.http {
        runtime.write_all(b"\n")?;
        runtime.write_all(include_bytes!("../runtime/http.c"))?;
    }
    let mut clang = tool("CSXX_CLANG", "clang");
    // csxx can be built with MSVC while the generated program targets MinGW.
    let mingw = cfg!(windows)
        && (cfg!(target_env = "gnu")
            || Path::new(clang.get_program())
                .file_name()
                .is_some_and(|n| n == MINGW_CLANG));
    if (features.tasks || features.queue) && cfg!(unix) {
        clang.arg("-pthread");
    }
    if !release && !cfg!(windows) {
        clang.arg("-gline-tables-only");
    }
    // The embedded C translation unit defines helpers for all programs.
    // Retain only reachable sections for self-contained Release builds.
    // User-supplied C may have entry points outside our static call graph.
    if release && sources.is_empty() {
        if cfg!(target_os = "macos") {
            clang.arg("-Wl,-dead_strip");
        } else if cfg!(target_os = "linux") {
            clang.args([
                "-ffunction-sections",
                "-fdata-sections",
                "-Wl,--gc-sections",
            ]);
        }
    }
    clang
        .args([
            "-x",
            "ir",
            "-Wno-override-module",
            if release { "-O2" } else { "-O0" },
        ])
        .arg(ir)
        .args(["-x", "c"])
        .arg(runtime.path())
        .args(sources);
    if features.listener && cfg!(windows) {
        if !mingw {
            clang.args(["-Xlinker", "ws2_32.lib"]);
        } else {
            clang.arg("-lws2_32");
        }
    }
    if features.http {
        if cfg!(windows) && !mingw {
            clang.args(["-Xlinker", "winhttp.lib"]);
        } else if cfg!(windows) {
            clang.arg("-lwinhttp");
        } else {
            clang.arg("-lcurl");
        }
    }
    if cfg!(target_os = "linux") {
        clang.arg("-lm");
    }
    if features.sqlite && cfg!(unix) {
        clang.arg("-lsqlite3");
    }
    if mingw {
        clang.arg("-lshell32");
    }
    invoke(clang.arg("-o").arg(output))
}

fn compile(clang: &mut Command) -> Result<()> {
    let status = clang
        .status()
        .context("could not start clang (set CSXX_CLANG to its path)")?;
    ensure!(status.success(), "clang failed ({status})");
    Ok(())
}

pub fn build(
    project: &Project,
    ir: &str,
    release: bool,
    features: Runtime,
    header: Option<&str>,
) -> Result<PathBuf> {
    let profile = if release { "Release" } else { "Debug" };
    let obj = project.directory.join("obj").join(profile);
    let bin = project.directory.join("bin").join(profile);
    for dir in [&obj, &bin] {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    // Keep concurrent builds separate and never replace a working binary on a link failure.
    let mut ll = NamedTempFile::new_in(&obj)?;
    ll.write_all(ir.as_bytes())?;
    let work = tempdir_in(&bin)?;
    let name = format!("{}{}", project.name, env::consts::EXE_SUFFIX);
    let executable = bin.join(&name);
    let staged = work.path().join(name);
    // Keep the include directory private to this invocation. An unrelated
    // build must never race us to replace the prototypes used by Clang.
    let include = if let Some(text) = header {
        let dir = tempdir_in(&obj)?;
        fs::write(dir.path().join("csxx.h"), text)?;
        Some(dir)
    } else {
        None
    };
    link(
        ll.path(),
        &staged,
        release,
        &project.native_sources,
        features,
        |command| {
            if let Some(dir) = &include {
                command.arg("-I").arg(dir.path());
            }
            compile(command)
        },
    )?;
    if cfg!(target_os = "macos") && !release {
        // Clang runs dsymutil before discarding its temporary object files.
        // Keep the line tables next to the final binary. Only replace files
        // emitted by dsymutil, even if the destination already exists.
        let bundle = format!("{}.dSYM", project.name);
        let symbols = work.path().join(&bundle);
        if symbols.is_dir() {
            install_symbols(&symbols, &bin.join(bundle))?;
        }
    }
    if let Some(dir) = include {
        fs::rename(
            dir.path().join("csxx.h"),
            obj.join(format!("{}.h", project.name)),
        )?;
    }
    ll.persist(obj.join(format!("{}.ll", project.name)))?;
    fs::rename(staged, &executable)?;
    Ok(executable)
}

fn install_symbols(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            install_symbols(&entry.path(), &target)?;
        } else {
            fs::rename(entry.path(), target)?;
        }
    }
    Ok(())
}

// Preserve the selected executable's name. Canonicalizing a symlink can
// change which driver the LLVM tool dispatches to.
fn selected_path(command: &Command) -> PathBuf {
    let program = Path::new(command.get_program());
    let executable = |mut path: PathBuf| {
        if cfg!(windows) && path.extension().is_none() {
            path.set_extension("exe");
        }
        let metadata = path.metadata().ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o111 == 0 {
                return None;
            }
        }
        metadata
            .is_file()
            .then(|| std::path::absolute(&path).unwrap_or(path))
    };
    let found = if program.components().count() > 1 {
        executable(program.to_path_buf())
    } else {
        env::var_os("PATH").and_then(|paths| {
            env::split_paths(&paths).find_map(|dir| executable(dir.join(program)))
        })
    };
    found.unwrap_or_else(|| program.to_path_buf())
}

// Probe output belongs in the report, including diagnostics from wrappers.
fn probe(command: &mut Command) -> Result<String> {
    let output = command.output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "{}: {}{}",
        output.status,
        stderr.trim(),
        stdout.trim()
    );
    Ok(stdout.trim().to_owned())
}

struct ToolInfo {
    path: PathBuf,
    version: Option<String>,
    target: Option<String>,
    error: Option<String>,
}

impl ToolInfo {
    fn inspect(variable: &str, name: &str) -> Self {
        let mut command = tool(variable, name);
        let path = selected_path(&command);
        let result = probe(command.arg("--version")).and_then(|text| {
            ensure!(!text.is_empty(), "empty version output");
            Ok(text)
        });
        let text = result.as_deref().unwrap_or_default();
        let target = text
            .lines()
            .find_map(|line| line.strip_prefix("Target: "))
            .map(str::to_owned)
            .or_else(|| {
                if name == "clang" && result.is_ok() {
                    probe(tool(variable, name).arg("-dumpmachine"))
                        .ok()
                        .filter(|s| !s.is_empty())
                } else {
                    None
                }
            });
        Self {
            path,
            version: text.lines().next().map(str::to_owned),
            target,
            error: result.err().map(|e| format!("{e} (configure {variable})")),
        }
    }

    fn report(&self, required: bool) -> Value {
        json!({
            "required": required,
            "available": self.error.is_none(),
            "path": self.path.to_string_lossy(),
            "version": self.version,
            "target": self.target,
            "error": self.error,
        })
    }

    fn print(&self, name: &str, required: bool) {
        println!("{name} path: {}", self.path.display());
        if let Some(version) = &self.version {
            println!("{version}");
        }
        if let Some(target) = &self.target {
            println!("Target: {target}");
        }
        if let Some(error) = &self.error {
            let impact = if required {
                "required for builds"
            } else {
                "optional, formatting only"
            };
            println!("{name} unavailable ({impact}): {error}");
        }
    }
}

/// Link and run only compiler-generated layout code in an isolated directory.
/// Project inputs (including NativeCompile files and project names) never
/// enter this command or its include path.
pub(super) fn probe_layout(ir: &str, c: &str) -> Result<String> {
    let work = tempdir()?;
    let root = work.path();
    fs::write(root.join("layout.ll"), ir)?;
    fs::write(root.join("layout.c"), c)?;
    let name = format!("layout{}", env::consts::EXE_SUFFIX);
    let clang = selected_path(&tool("CSXX_CLANG", "clang"));
    probe(Command::new(clang).current_dir(root).args([
        "-Wno-override-module",
        "-std=c11",
        "layout.ll",
        "layout.c",
        "-o",
        &name,
    ]))
    .context("compiling the C and LLVM ABI probe with Clang 15+ (set CSXX_CLANG to its path)")?;
    probe(Command::new(root.join(name)).current_dir(root)).context("running the host ABI probe")
}

fn check_headers() -> Result<()> {
    let work = tempdir()?;
    let c = work.path().join("headers.c");
    fs::write(
        &c,
        "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n",
    )?;
    probe(tool("CSXX_CLANG", "clang").arg("-fsyntax-only").arg(c))
        .context("check the C development headers and platform SDK")?;
    Ok(())
}

fn check_link() -> Result<()> {
    let work = tempdir()?;
    let ll = work.path().join("probe.ll");
    fs::write(
        &ll,
        "define i32 @main() {\n  %a = alloca i32\n  store i32 0, ptr %a\n  ret i32 0\n}\n",
    )?;
    let binary = work
        .path()
        .join(format!("probe{}", env::consts::EXE_SUFFIX));
    link(&ll, &binary, true, &[], Runtime::default(), |command| {
        probe(command).map(drop)
    })
    .context("check Clang 15+, the system linker and SDK libraries")?;
    probe(&mut Command::new(&binary)).context("running the linked native probe")?;
    Ok(())
}

fn check_report(result: &Option<Result<()>>) -> Value {
    let (status, error) = match result {
        Some(Ok(())) => ("passed", None),
        Some(Err(e)) => ("failed", Some(format!("{e:#}"))),
        None => ("skipped", None),
    };
    json!({ "status": status, "error": error })
}

pub fn doctor(as_json: bool) -> ExitCode {
    let clang = ToolInfo::inspect("CSXX_CLANG", "clang");
    let formatter = ToolInfo::inspect("CSXX_CLANG_FORMAT", "clang-format");
    let headers = clang.error.is_none().then(check_headers);
    let link = matches!(headers, Some(Ok(()))).then(check_link);
    let ok = matches!(link, Some(Ok(())));
    let version = env!("CARGO_PKG_VERSION");
    let (os, arch) = (env::consts::OS, env::consts::ARCH);
    if as_json {
        let report = json!({
            "schema": 1, "ok": ok,
            "csxx": { "version": version, "path": env::current_exe().ok().map(|p| p.display().to_string()) },
            "host": { "os": os, "arch": arch },
            "clang": clang.report(true),
            "clang_format": formatter.report(false),
            "headers": check_report(&headers),
            "link": check_report(&link),
        });
        println!("{report}");
    } else {
        println!("csxx {version} ({os}-{arch})");
        clang.print("clang", true);
        formatter.print("clang-format", false);
        for (name, result) in [
            ("System C headers", headers),
            ("LLVM IR compilation and native linking", link),
        ] {
            match result {
                Some(Ok(())) => println!("{name} passed."),
                Some(Err(error)) => println!("{name} failed: {error:#}"),
                None => println!("{name} skipped."),
            }
        }
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn formatted(input: &[u8]) -> Result<Vec<u8>> {
    let mut child = tool("CSXX_CLANG_FORMAT", "clang-format")
        .args([
            "--assume-filename=Program.cs",
            "--style={BasedOnStyle: Microsoft, SortIncludes: Never}",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("could not start clang-format (set CSXX_CLANG_FORMAT to its path)")?;
    let mut stdin = child.stdin.take().unwrap();
    let output = std::thread::scope(|scope| -> Result<_> {
        let writer = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output()?;
        writer.join().unwrap()?;
        Ok(output)
    })?;
    ensure!(
        output.status.success(),
        "clang-format failed ({})",
        output.status
    );
    ensure!(
        !output.stdout.is_empty() || input.is_empty(),
        "clang-format returned empty output"
    );
    Ok(output.stdout)
}

pub fn format(project: &Project, check: bool) -> Result<()> {
    let mut changes = Vec::new();
    for path in &project.own_files {
        let input = fs::read(path)?;
        let result = formatted(&input)?;
        if input != result {
            changes.push((path, result));
        }
    }
    if check && !changes.is_empty() {
        for (path, _) in changes {
            eprintln!("Would format {}", path.display());
        }
        bail!("formatting differences found");
    }
    for (path, result) in changes {
        let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
        temp.write_all(&result)?;
        temp.as_file()
            .set_permissions(fs::metadata(path)?.permissions())?;
        temp.persist(path)?;
        eprintln!("Formatted {}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_trim_standalone_release_programs_on_supported_linkers() -> Result<()> {
        let dir = tempdir()?;
        for (release, native) in [(true, false), (true, true), (false, false), (false, true)] {
            let sources = native.then(|| dir.path().join("extra.c"));
            link(
                &dir.path().join("program.ll"),
                &dir.path().join("program"),
                release,
                sources.as_slice(),
                Runtime::default(),
                |command| {
                    let has = |flag: &str| command.get_args().any(|arg| arg == flag);
                    let standalone = release && !native;
                    assert_eq!(
                        has("-Wl,-dead_strip"),
                        standalone && cfg!(target_os = "macos")
                    );
                    for flag in [
                        "-ffunction-sections",
                        "-fdata-sections",
                        "-Wl,--gc-sections",
                    ] {
                        assert_eq!(has(flag), standalone && cfg!(target_os = "linux"));
                    }
                    Ok(())
                },
            )?;
        }
        Ok(())
    }

    #[test]
    fn private_toolchain_requires_the_sdk_layout_and_exact_tools() -> Result<()> {
        let root = tempdir()?;
        let exe = root.path().join("bin/csxx.exe");
        let tools = root.path().join("toolchain/bin");
        fs::create_dir_all(&tools)?;
        assert_eq!(sdk_tool(&exe, "clang"), None);
        for (name, file) in [("clang", MINGW_CLANG), ("clang-format", "clang-format.exe")] {
            let expected = tools.join(file);
            fs::write(&expected, b"")?;
            assert_eq!(sdk_tool(&exe, name), Some(expected));
            assert_eq!(sdk_tool(&root.path().join("other/csxx.exe"), name), None);
        }
        assert_eq!(sdk_tool(&exe, "unrelated"), None);
        Ok(())
    }
}
