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

mod native;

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

pub(crate) fn tool(variable: &str, default: &str) -> Command {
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

#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct Runtime {
    #[serde(default)]
    pub memory_profile: crate::ast::MemoryProfile,
    pub sqlite: bool,
    pub postgres: bool,
    pub streams: bool,
    pub listener: bool,
    pub http: bool,
    pub json: bool,
    pub tasks: bool,
    pub queue: bool,
    pub channels: bool,
    #[serde(default)]
    pub ffi: bool,
    #[serde(default)]
    pub os_sys: bool,
    #[serde(default)]
    pub fuzz: bool,
    #[serde(default)]
    pub array_views: bool,
}

#[allow(dead_code)]
fn runtime(native: bool, features: Runtime) -> Vec<u8> {
    runtime_for_target(native, features, None)
}

fn runtime_for_target(
    native: bool,
    features: Runtime,
    target: Option<crate::target::TargetSpec>,
) -> Vec<u8> {
    // Embed the runtime so a copied csxx executable remains self-contained.
    let mut runtime = Vec::new();
    if features.memory_profile == crate::ast::MemoryProfile::Kernel {
        if target.is_some_and(|t| t.is_bare_metal()) {
            runtime.extend_from_slice(b"#define CSXX_BARE_METAL_TARGET 1\n");
        }
        runtime.extend_from_slice(include_bytes!("../runtime/kernel.c"));
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/native_mem.c"));
        return runtime;
    }
    if features.memory_profile == crate::ast::MemoryProfile::Freestanding {
        if features.fuzz {
            runtime.extend_from_slice(b"#define CSXX_FUZZ 1\n");
        }
        if target.is_some_and(|t| t.is_wasm()) {
            runtime.extend_from_slice(include_bytes!("../runtime/wasm.c"));
            runtime.extend_from_slice(b"\n");
        }
        runtime.extend_from_slice(include_bytes!("../runtime/freestanding.c"));
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/native_mem.c"));
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/com.c"));
        if features.fuzz {
            runtime.extend_from_slice(b"\n");
            runtime.extend_from_slice(include_bytes!("../runtime/fuzz.c"));
        }
        return runtime;
    }
    if features.fuzz {
        runtime.extend_from_slice(b"#define CSXX_FUZZ 1\n");
    }
    if native {
        // Linked C code may interleave its own stdio reads with Console.
        runtime.extend_from_slice(b"#define CSXX_NATIVE_INPUT 1\n");
    }
    if features.array_views {
        runtime.extend_from_slice(b"#define CSXX_ARRAY_VIEWS 1\n");
    }
    if features.tasks {
        runtime.extend_from_slice(b"#define CSXX_TASKS 1\n#define CSXX_FILES 1\n");
    }
    if features.listener {
        runtime.extend_from_slice(b"#define CSXX_LISTENER 1\n");
    }
    if features.http {
        runtime.extend_from_slice(b"#define CSXX_HTTP 1\n");
    }
    if features.channels {
        runtime.extend_from_slice(b"#define CSXX_CHANNELS 1\n");
    }
    if features.queue {
        runtime.extend_from_slice(b"#define CSXX_QUEUE 1\n");
    }
    if features.tasks || features.queue {
        runtime.extend_from_slice(b"#define CSXX_NATIVE_TRANSFERS 1\n");
    }
    if features.streams {
        runtime.extend_from_slice(b"#define CSXX_STREAMS 1\n");
    }
    if features.sqlite {
        runtime.extend_from_slice(b"#define CSXX_SQLITE 1\n");
    }
    if features.postgres {
        runtime.extend_from_slice(b"#define CSXX_POSTGRES 1\n");
    }
    if features.ffi {
        runtime.extend_from_slice(b"#define CSXX_FFI 1\n");
    }
    if features.os_sys {
        runtime.extend_from_slice(b"#define CSXX_OS_SYS 1\n");
    }
    if target.is_some_and(|t| t.is_wasm()) {
        runtime.extend_from_slice(include_bytes!("../runtime/wasm.c"));
        runtime.extend_from_slice(b"\n");
    }
    runtime.extend_from_slice(include_bytes!("../runtime/csxx.c"));
    runtime.extend_from_slice(b"\n");
    runtime.extend_from_slice(include_bytes!("../runtime/native_mem.c"));
    if features.tasks || features.queue {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/transfer.c"));
    }
    runtime.extend_from_slice(b"\n");
    runtime.extend_from_slice(include_bytes!("../runtime/com.c"));
    if features.ffi {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/ffi.c"));
    }
    if features.sqlite {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/sqlite.c"));
    }
    if features.postgres {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/postgres.c"));
    }
    if features.streams {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/streams.c"));
    }
    if features.listener {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/tls.c"));
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/listener.c"));
        if features.json {
            runtime.extend_from_slice(b"\n");
            runtime.extend_from_slice(include_bytes!("../runtime/jwt.c"));
        }
    }
    if features.tasks {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/tasks.c"));
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/groups.c"));
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/files.c"));
        if features.postgres {
            runtime.extend_from_slice(b"\n");
            runtime.extend_from_slice(include_bytes!("../runtime/postgres_async.c"));
        }
        if features.listener {
            runtime.extend_from_slice(b"\n");
            runtime.extend_from_slice(include_bytes!("../runtime/listener_async.c"));
        }
        if features.streams {
            runtime.extend_from_slice(b"\n");
            runtime.extend_from_slice(include_bytes!("../runtime/stream_async.c"));
        }
    }
    if features.queue {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/queue.c"));
    }
    if features.channels {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/channels.c"));
    }
    if features.json {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/json.c"));
    }
    if features.http {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/http.c"));
    }
    if features.os_sys {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/os_sys.c"));
    }
    if features.fuzz {
        runtime.extend_from_slice(b"\n");
        runtime.extend_from_slice(include_bytes!("../runtime/fuzz.c"));
    }
    runtime
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LtoMode {
    Thin,
    Full,
}

impl LtoMode {
    pub fn parse(raw: &str) -> Result<Self> {
        if raw.eq_ignore_ascii_case("thin") {
            Ok(Self::Thin)
        } else if raw.eq_ignore_ascii_case("full") || raw.eq_ignore_ascii_case("fat") {
            Ok(Self::Full)
        } else {
            bail!("unsupported --lto mode '{raw}' (expected thin or full)")
        }
    }

    pub fn clang_flag(self) -> &'static str {
        match self {
            Self::Thin => "-flto=thin",
            Self::Full => "-flto=full",
        }
    }
}

pub fn parse_sanitizers(raw: Option<&str>) -> Result<Vec<String>> {
    let Some(raw) = raw else {
        return Ok(vec![]);
    };
    let mut out = Vec::new();
    for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let norm = if item.eq_ignore_ascii_case("address") || item.eq_ignore_ascii_case("asan") {
            "address"
        } else if item.eq_ignore_ascii_case("thread") || item.eq_ignore_ascii_case("tsan") {
            "thread"
        } else if item.eq_ignore_ascii_case("undefined") || item.eq_ignore_ascii_case("ubsan") {
            "undefined"
        } else {
            bail!("unsupported sanitizer '{item}' (expected address, thread, or undefined)");
        };
        if !out.iter().any(|s| s == norm) {
            out.push(norm.to_owned());
        }
    }
    ensure!(
        !(out.iter().any(|s| s == "address") && out.iter().any(|s| s == "thread")),
        "cannot combine address and thread sanitizers in the same build"
    );
    Ok(out)
}

#[derive(Clone, Default)]
pub struct BuildOptions {
    pub release: bool,
    pub reserve_stdout: bool,
    pub target: Option<crate::target::TargetSpec>,
    pub emit_obj: bool,
    pub linker_script: Option<PathBuf>,
    pub target_cpu: Option<String>,
    pub lto: Option<LtoMode>,
    pub pgo_generate: Option<String>,
    pub pgo_use: Option<PathBuf>,
    pub sanitizers: Vec<String>,
    pub fuzz_coverage: bool,
}

pub fn compile_ir_to_bitcode(
    ir: &str,
    release: bool,
    target: Option<crate::target::TargetSpec>,
    memory_profile: crate::ast::MemoryProfile,
    target_cpu: Option<&str>,
    reserve_stdout: bool,
) -> Result<Vec<u8>> {
    native::compile_bitcode(
        ir,
        release,
        target,
        memory_profile,
        target_cpu,
        reserve_stdout,
    )
}

pub fn build_fuzz(
    project: &Project,
    fuzz_name: &str,
    ir: &str,
    mut features: Runtime,
    header: Option<&str>,
    sanitizers: &[String],
) -> Result<PathBuf> {
    features.fuzz = true;
    let obj = project.directory.join("obj").join("fuzz");
    let bin = project.directory.join("obj").join("fuzz").join("bin");
    for dir in [&obj, &bin] {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let exe_name = format!("{fuzz_name}{}", env::consts::EXE_SUFFIX);
    let executable = bin.join(&exe_name);
    let work = tempdir_in(&bin)?;
    let staged = work.path().join(&exe_name);
    let include = if let Some(text) = header {
        let dir = tempdir_in(&obj)?;
        fs::write(dir.path().join("csxx.h"), text)?;
        Some(dir)
    } else {
        None
    };
    let options = BuildOptions {
        release: true,
        reserve_stdout: false,
        target: None,
        emit_obj: false,
        linker_script: project.linker_script.clone(),
        target_cpu: project.target_cpu.clone(),
        lto: None,
        pgo_generate: None,
        pgo_use: None,
        sanitizers: sanitizers.to_vec(),
        fuzz_coverage: true,
    };
    let linked = native::build(
        ir,
        &staged,
        &executable,
        &options,
        &project.native_sources,
        features,
        include.as_ref().map(|d| d.path()),
    )?;
    if linked {
        fs::rename(&staged, &executable)?;
    }
    Ok(executable)
}

pub fn profile(release: bool) -> &'static str {
    if release { "Release" } else { "Debug" }
}

pub fn build(
    project: &Project,
    ir: &str,
    options: BuildOptions,
    features: Runtime,
    header: Option<&str>,
) -> Result<PathBuf> {
    let profile = profile(options.release);
    let (obj, bin, name) = if let Some(spec) = options.target {
        let out_name = if options.emit_obj {
            format!("{}.{}", project.name, spec.obj_ext())
        } else {
            format!("{}{}", project.name, spec.exe_suffix())
        };
        (
            project
                .directory
                .join("obj")
                .join(spec.triple)
                .join(profile),
            project
                .directory
                .join("bin")
                .join(spec.triple)
                .join(profile),
            out_name,
        )
    } else {
        let out_name = if options.emit_obj {
            let host = crate::target::TargetSpec::host();
            format!("{}.{}", project.name, host.obj_ext())
        } else {
            format!("{}{}", project.name, env::consts::EXE_SUFFIX)
        };
        (
            project.directory.join("obj").join(profile),
            project.directory.join("bin").join(profile),
            out_name,
        )
    };
    for dir in [&obj, &bin] {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    // Keep concurrent builds separate and never replace a working binary on a link failure.
    let mut ll = NamedTempFile::new_in(&obj)?;
    ll.write_all(ir.as_bytes())?;
    let work = tempdir_in(&bin)?;
    let executable = bin.join(&name);
    let staged = work.path().join(&name);
    // Keep the include directory private to this invocation. An unrelated
    // build must never race us to replace the prototypes used by Clang.
    let include = if let Some(text) = header {
        let dir = tempdir_in(&obj)?;
        fs::write(dir.path().join("csxx.h"), text)?;
        Some(dir)
    } else {
        None
    };
    let linked = native::build(
        ir,
        &staged,
        &executable,
        &options,
        &project.native_sources,
        features,
        include.as_ref().map(|dir| dir.path()),
    )?;
    let is_windows = options.target.map_or(cfg!(windows), |t| t.is_windows());
    let is_apple_host_macho =
        cfg!(target_os = "macos") && options.target.is_none_or(|t| t.is_macos() || t.is_ios());
    if linked && !options.emit_obj && is_windows && !options.release {
        let pdb_name = format!("{}.pdb", project.name);
        let staged_pdb = work.path().join(&pdb_name);
        if staged_pdb.is_file() {
            let _ = fs::rename(&staged_pdb, bin.join(pdb_name));
        }
    }
    if linked && !options.emit_obj && is_apple_host_macho && !options.release {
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
    if linked {
        fs::rename(staged, &executable)?;
    }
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
pub(crate) fn selected_path(command: &Command) -> PathBuf {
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
    let source = work.path().join("runtime.c");
    fs::write(&source, runtime(false, Runtime::default()))?;
    native::probe_link(&ll, &source, &binary)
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

fn toolchain_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "Check the active SDK with `xcrun --show-sdk-path`. Install missing Xcode Command Line Tools with `xcode-select --install`."
    } else if cfg!(windows) {
        "Run the Windows installer with -WithLLVM, or use Clang 15+ in Developer PowerShell with the Visual Studio C++ tools and Windows SDK."
    } else {
        "Install Clang 15+, a linker and the system C headers. On Ubuntu 24.04 install clang and build-essential."
    }
}

pub fn doctor(as_json: bool) -> ExitCode {
    let clang = ToolInfo::inspect("CSXX_CLANG", "clang");
    let formatter = ToolInfo::inspect("CSXX_CLANG_FORMAT", "clang-format");
    let headers = clang.error.is_none().then(check_headers);
    let link = matches!(headers, Some(Ok(()))).then(check_link);
    let ok = matches!(link, Some(Ok(())));
    let hint = if ok {
        None
    } else if clang.error.is_some() && env::var_os("CSXX_CLANG").is_some() {
        Some(
            "CSXX_CLANG overrides tool discovery. Point it at a Clang 15+ executable or unset it, then run `csxx doctor` again.",
        )
    } else {
        Some(toolchain_hint())
    };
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
            "hint": hint,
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
        if let Some(hint) = hint {
            println!("{hint}");
            println!("You can still use `csxx check` to type-check your source.");
        } else {
            println!("Use `csxx build --print-path` in a project to locate its native executable.");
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
