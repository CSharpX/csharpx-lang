//! Keep generated LLVM, embedded runtime and user C in separate translation
//! units. A source edit should not re-optimize the entire runtime.
use super::{BuildOptions, MINGW_CLANG, Runtime, probe, runtime_for_target, selected_path, tool};
use crate::cache::{self, trace};
use crate::target::{TargetOs, TargetSpec};
use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::Instant,
};
use tempfile::tempdir_in;

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod links;

const CLANG_ERROR: &str =
    "could not start clang (set CSXX_CLANG to its path and run `csxx doctor`)";

fn clang() -> Command {
    tool("CSXX_CLANG", "clang")
}

fn has_tool_on_path(name: &str) -> bool {
    env::var_os("PATH")
        .is_some_and(|paths| env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

fn find_wasm_ld() -> Option<Command> {
    if let Some(custom) = env::var_os("CSXX_WASM_LD")
        && !custom.is_empty()
    {
        return Some(Command::new(custom));
    }
    let name = if cfg!(windows) {
        "wasm-ld.exe"
    } else {
        "wasm-ld"
    };
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(Command::new(cand));
            }
        }
    }
    for fixed in [
        "/opt/homebrew/bin/wasm-ld",
        "/opt/homebrew/opt/lld/bin/wasm-ld",
        "/opt/homebrew/opt/llvm/bin/wasm-ld",
        "/usr/local/bin/wasm-ld",
        "/usr/local/opt/lld/bin/wasm-ld",
        "/usr/local/opt/llvm/bin/wasm-ld",
        "/usr/bin/wasm-ld",
    ] {
        if Path::new(fixed).is_file() {
            return Some(Command::new(fixed));
        }
    }
    None
}

fn probe_ios_sdk() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = Command::new("xcrun")
        .args(["--sdk", "iphoneos", "--show-sdk-path"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

struct Flags {
    compile: Vec<String>,
    ir_extra: Vec<String>,
    link: Vec<String>,
    target: Option<TargetSpec>,
    pgo_stamp: Option<[u8; 32]>,
}

impl Flags {
    #[allow(dead_code)]
    fn new(release: bool, native: bool, features: Runtime) -> Self {
        Self::for_options(
            &BuildOptions {
                release,
                ..Default::default()
            },
            native,
            features,
        )
    }

    fn for_options(options: &BuildOptions, native: bool, features: Runtime) -> Self {
        let release = options.release;
        let target = options.target;
        let linker_script = options.linker_script.as_deref();
        let target_cpu = options.target_cpu.as_deref();
        let spec = target.unwrap_or_else(TargetSpec::host);
        let is_wasm = spec.is_wasm();
        let is_bare_metal = spec.is_bare_metal();
        let is_kernel = features.memory_profile == crate::ast::MemoryProfile::Kernel;
        let is_windows = spec.is_windows();
        let is_macos = spec.is_macos();
        let is_ios = spec.is_ios();
        let is_linux = spec.is_linux_family();
        let is_unix = is_macos || is_ios || is_linux;

        let mut compile = vec![if release { "-O2" } else { "-O0" }.to_owned()];
        if let Some(explicit) = target {
            compile.push(format!("--target={}", explicit.llvm_triple()));
        }
        if is_wasm || is_bare_metal || is_kernel {
            compile.push("-ffreestanding".into());
            compile.push("-fno-builtin".into());
        }
        if is_bare_metal || is_kernel {
            compile.push("-fno-stack-protector".into());
        }
        if is_bare_metal {
            match spec.arch {
                crate::llvm::ffi::TargetArch::X86_64SysV
                | crate::llvm::ffi::TargetArch::X86_64Win64 => {
                    compile.push("-mno-red-zone".into());
                }
                crate::llvm::ffi::TargetArch::RiscV64 => {
                    compile.extend([
                        "-march=rv64gc".into(),
                        "-mabi=lp64d".into(),
                        "-mcmodel=medany".into(),
                    ]);
                }
                _ => {}
            }
        }
        if let Some(cpu) = target_cpu.filter(|s| !s.is_empty()) {
            match spec.arch {
                crate::llvm::ffi::TargetArch::X86_64SysV
                | crate::llvm::ffi::TargetArch::X86_64Win64 => {
                    compile.push(format!("-march={cpu}"));
                }
                crate::llvm::ffi::TargetArch::AArch64
                | crate::llvm::ffi::TargetArch::AArch64Win64
                | crate::llvm::ffi::TargetArch::RiscV64 => {
                    compile.push(format!("-mcpu={cpu}"));
                }
                crate::llvm::ffi::TargetArch::Wasm32 => {}
            }
        }
        if let Some(sysroot) = env::var("CSXX_SYSROOT").ok().filter(|s| !s.is_empty()) {
            if is_macos || is_ios {
                compile.push("-isysroot".into());
                compile.push(sysroot);
            } else {
                compile.push(format!("--sysroot={sysroot}"));
            }
        } else if is_ios && let Some(sdk) = probe_ios_sdk() {
            compile.push("-isysroot".into());
            compile.push(sdk);
            compile.push("-miphoneos-version-min=15.0".into());
        }
        if (features.tasks || features.queue || features.postgres)
            && is_unix
            && spec.os != TargetOs::Android
        {
            compile.push("-pthread".into());
        }
        if let Some(lto) = options.lto
            && !is_wasm
        {
            compile.push(lto.clang_flag().into());
        }
        if let Some(pgo_gen) = &options.pgo_generate {
            if pgo_gen.is_empty() {
                compile.push("-fprofile-instr-generate".into());
            } else {
                compile.push(format!("-fprofile-instr-generate={pgo_gen}"));
            }
        }
        let mut pgo_stamp = None;
        if let Some(pgo_path) = &options.pgo_use {
            compile.push(format!("-fprofile-instr-use={}", pgo_path.display()));
            if let Ok(bytes) = fs::read(pgo_path) {
                pgo_stamp = Some(cache::digest(&[&bytes]));
            }
        }
        if !options.sanitizers.is_empty() {
            let joined = options.sanitizers.join(",");
            compile.push(format!("-fsanitize={joined}"));
            compile.push("-fno-omit-frame-pointer".into());
            compile.push("-fno-sanitize-recover=all".into());
            // On Windows MSVC, Visual Studio's LIB path exposes MSVC's incompatible
            // clang_rt.ubsan_standalone-x86_64.lib (__coe_win symbols). Using trap mode
            // keeps full LLVM UBSan checks active without conflicting runtime archives.
            if is_windows && options.sanitizers.iter().any(|s| s == "undefined") {
                compile.push("-fsanitize-trap=undefined".into());
            }
        }
        let mut ir_extra = Vec::new();
        if options.fuzz_coverage {
            ir_extra.push("-fsanitize-coverage=trace-pc-guard,trace-cmp".into());
        }
        let mut link = compile.clone();
        if let Some(linker) = env::var("CSXX_LINKER").ok().filter(|s| !s.is_empty()) {
            link.push(format!("-fuse-ld={linker}"));
        } else if options.lto.is_some() && (is_windows || (is_linux && has_tool_on_path("ld.lld")))
        {
            link.push("-fuse-ld=lld".into());
        }
        if is_bare_metal {
            link.push("-nostdlib".into());
            if spec.is_uefi() {
                link.extend([
                    "-Wl,-entry:efi_main".into(),
                    "-Wl,-subsystem:efi_application".into(),
                ]);
            }
        }
        if let Some(script) = linker_script {
            link.push(format!("-Wl,-T,{}", script.display()));
        }
        let mingw = target.is_none()
            && cfg!(windows)
            && (cfg!(target_env = "gnu")
                || Path::new(clang().get_program())
                    .file_name()
                    .is_some_and(|n| n == MINGW_CLANG));
        if !release && !is_wasm {
            if is_windows && !mingw {
                compile.extend(["-g".into(), "-gcodeview".into()]);
                link.extend(["-Xlinker".into(), "/DEBUG".into()]);
            } else {
                compile.push("-g".into());
            }
        }
        // User-supplied C may have entry points outside our static call graph,
        // and SanitizerCoverage relies on linker guard sections staying intact.
        if release && !native && !is_wasm && !options.fuzz_coverage {
            if is_macos || is_ios {
                link.push("-Wl,-dead_strip".into());
            } else if is_linux {
                compile.extend(["-ffunction-sections".into(), "-fdata-sections".into()]);
                link.push("-Wl,--gc-sections".into());
            }
        }
        if options.fuzz_coverage && is_windows && !mingw {
            link.extend(["-Xlinker".into(), "/OPT:NOREF".into()]);
        }
        if (features.listener || features.postgres || features.os_sys) && is_windows {
            if mingw {
                link.push("-lws2_32".into());
            } else {
                link.extend(["-Xlinker".into(), "ws2_32.lib".into()]);
            }
        }
        if features.os_sys && is_windows {
            if mingw {
                link.push("-ladvapi32".into());
            } else {
                link.extend(["-Xlinker".into(), "advapi32.lib".into()]);
            }
        }
        if features.http && !is_wasm {
            if is_windows && !mingw {
                link.extend(["-Xlinker".into(), "winhttp.lib".into()]);
            } else if is_windows {
                link.push("-lwinhttp".into());
            } else {
                link.push("-lcurl".into());
            }
        }
        if is_linux {
            link.push("-lm".into());
        }
        if features.sqlite && is_unix {
            link.push("-lsqlite3".into());
        }
        if (features.listener || features.postgres || features.ffi) && is_linux {
            link.push("-ldl".into());
        }
        if mingw {
            link.push("-lshell32".into());
        }
        Self {
            compile,
            ir_extra,
            link,
            target,
            pgo_stamp,
        }
    }

    fn compiler(&self, language: &str) -> Command {
        let mut command = clang();
        // Both generated units are stdin snapshots. Their source locations
        // already live in DIFile nodes or preprocessor markers. Keep the
        // project cwd out of otherwise identical runtime objects.
        command.args(&self.compile);
        if language == "ir" {
            command.args(&self.ir_extra);
        }
        command.args([
            "-ffile-compilation-dir=.",
            "-Wno-override-module",
            "-c",
            "-x",
            language,
            "-",
        ]);
        command
    }

    fn expand(&self, runtime: &[u8]) -> Result<Vec<u8>> {
        // Preprocess on every build. This also catches new/shadowed system
        // headers and changes in conditional includes. Compile this exact
        // snapshot, so a header cannot change between hashing and Clang.
        let mut result = pipe(
            clang()
                .args(&self.compile)
                .args(["-E", "-dD", "-x", "c", "-"]),
            runtime,
        )?;
        let expanded = std::mem::take(&mut result.stdout);
        check(result, false)?;
        Ok(expanded)
    }

    // The driver expands its defaults, SDK, deployment target, version,
    // triple, resource paths and target-specific options. Do not guess if
    // the selected compiler cannot describe the invocation.
    fn toolchain(&self) -> Option<String> {
        let program = selected_path(&clang());
        let mut file = fs::File::open(&program).ok()?;
        let metadata = file.metadata().ok()?;
        // Script wrappers may add flags conditionally or delegate to an
        // entirely different tool when they see a real compilation.
        let mut magic = [0u8; 2];
        io::Read::read_exact(&mut file, &mut magic).ok()?;
        if &magic == b"#!" {
            return None;
        }
        let version = self
            .compiler("ir")
            .args(["-###", "-o", "-"])
            .output()
            .ok()?;
        let text = std::str::from_utf8(&version.stderr).ok()?;
        if !version.status.success() || !text.contains("Target: ") || !text.contains("\"-cc1\"") {
            return None;
        }
        let mut inputs = vec![program.into_os_string()];
        for name in [
            "PATH",
            "SDKROOT",
            "DEVELOPER_DIR",
            "MACOSX_DEPLOYMENT_TARGET",
            "CSXX_SYSROOT",
            "CSXX_LINKER",
            "CSXX_WASM_LD",
            "CPATH",
            "C_INCLUDE_PATH",
            "INCLUDE",
            "LIB",
            "LIBRARY_PATH",
            "SOURCE_DATE_EPOCH",
        ] {
            if let Some(value) = env::var_os(name) {
                inputs.extend([name.into(), value]);
            }
        }
        let identity = format!(
            "{inputs:?} {} {:?} {:?} {:?} {:?} {:?}",
            metadata.len(),
            metadata.modified().ok()?,
            self.compile,
            self.ir_extra,
            self.link,
            self.pgo_stamp
        );
        Some(cache::key(&[
            identity.as_bytes(),
            &version.stderr,
            &version.stdout,
        ]))
    }
}

// Doctor must exercise the actual compiler and linker, even on a warm cache.
pub(super) fn probe_link(ir: &Path, source: &Path, binary: &Path) -> Result<()> {
    let flags = Flags::new(true, false, Runtime::default());
    probe(
        clang()
            .args(flags.compile)
            .arg("-Wno-override-module")
            .arg(ir)
            .arg(source)
            .args(flags.link)
            .arg("-o")
            .arg(binary),
    )
    .map(drop)
}

fn pipe(command: &mut Command, input: &[u8]) -> Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context(CLANG_ERROR)?;
    let mut stdin = child.stdin.take().unwrap();
    thread::scope(|scope| -> Result<_> {
        let writer = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output()?;
        let written = writer.join().unwrap();
        if output.status.success() {
            written?;
        }
        Ok(output)
    })
}

// Never turn a successful build with warnings into a silent cache hit.
fn check(output: Output, reserve_stdout: bool) -> Result<bool> {
    // Preserve native tool diagnostics without mixing them into a path or JSON report.
    if reserve_stdout {
        io::stderr().write_all(&output.stdout)?;
    } else {
        io::stdout().write_all(&output.stdout)?;
    }
    io::stderr().write_all(&output.stderr)?;
    ensure!(
        output.status.success(),
        "clang failed ({}). Run `csxx doctor` to check the base toolchain.",
        output.status
    );
    Ok(output.stdout.is_empty() && output.stderr.is_empty())
}

struct Build<'a> {
    flags: &'a Flags,
    reserve_stdout: bool,
    toolchain: Option<String>,
    work: &'a Path,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    link_plan: Option<Vec<u8>>,
}

impl Build<'_> {
    fn object(
        &self,
        stage: &str,
        source: &[u8],
        runtime: &[u8],
        start: Instant,
    ) -> Result<PathBuf> {
        let obj_ext = self
            .flags
            .target
            .map_or(if cfg!(windows) { "obj" } else { "o" }, |t| t.obj_ext());
        let output = self.work.join(stage).with_extension(obj_ext);
        let language = if stage == "runtime" {
            "cpp-output"
        } else {
            "ir"
        };
        let key = self.toolchain.as_ref().map(|driver| {
            let kind = if stage == "runtime" {
                "expanded-c-v2"
            } else {
                language
            };
            cache::key(&[driver.as_bytes(), kind.as_bytes(), runtime, source])
        });
        if let Some(bytes) = key.as_ref().and_then(|id| cache::get(stage, id)) {
            fs::write(&output, bytes)?;
            trace(stage, "hit", start);
            return Ok(output);
        }
        // -dD captures even unused header definitions for cache invalidation.
        // Clang processes those directives again with -x cpp-output. Replaying
        // them can expand a self-referencing field macro twice (glibc's
        // sa_handler, for example). Retain line markers, pragmas and offsets.
        let mut snapshot;
        let input = if stage == "runtime" {
            snapshot = source.to_vec();
            for line in snapshot.split_mut(|byte| *byte == b'\n') {
                if line.starts_with(b"#define ") || line.starts_with(b"#undef ") {
                    line.fill(b' ');
                }
            }
            snapshot.as_slice()
        } else {
            source
        };
        let quiet = check(
            pipe(self.flags.compiler(language).arg("-o").arg(&output), input)?,
            self.reserve_stdout,
        )?;
        if quiet && let Some(id) = &key {
            cache::put(stage, id, &fs::read(&output)?);
        }
        trace(
            stage,
            if key.is_some() { "miss" } else { "disabled" },
            start,
        );
        Ok(output)
    }

    fn native(
        &self,
        sources: &[PathBuf],
        include: Option<&Path>,
        objects: &mut Vec<PathBuf>,
    ) -> Result<()> {
        if sources.is_empty() {
            return Ok(());
        }
        let start = Instant::now();
        // External C can use time macros, inline assembly and arbitrary
        // include graphs, so always compile it and relink the result.
        for (index, source) in sources.iter().enumerate() {
            let output = self.work.join(format!("user{index}.o"));
            let mut command = clang();
            command
                .args(&self.flags.compile)
                .args(["-c", "-x", "c"])
                .arg(source);
            if let Some(dir) = include {
                command.arg("-I").arg(dir);
            }
            check(
                command
                    .arg("-o")
                    .arg(&output)
                    .output()
                    .context(CLANG_ERROR)?,
                self.reserve_stdout,
            )?;
            objects.push(output);
        }
        trace("native", "disabled", start);
        Ok(())
    }

    fn link(
        &self,
        objects: &[PathBuf],
        staged: &Path,
        _installed: &Path,
        _release: bool,
    ) -> Result<bool> {
        let start = Instant::now();
        if let Some(spec) = self.flags.target
            && spec.is_wasm()
        {
            if let Some(mut lld) = find_wasm_ld() {
                if spec.is_wasi() {
                    lld.args([
                        "--export=_start",
                        "--export=main",
                        "--export=csxx_wasm_stdout_ptr",
                        "--export=csxx_wasm_stdout_len",
                        "--export-dynamic",
                    ]);
                } else {
                    lld.args([
                        "--no-entry",
                        "--export=main",
                        "--export=csxx_wasm_stdout_ptr",
                        "--export=csxx_wasm_stdout_len",
                        "--export-dynamic",
                        "--allow-undefined",
                    ]);
                }
                let result = lld
                    .args(objects)
                    .arg("-o")
                    .arg(staged)
                    .output()
                    .context("could not start wasm-ld (install lld or set CSXX_WASM_LD)")?;
                check(result, self.reserve_stdout)?;
                trace("link", "disabled", start);
                return Ok(true);
            }
            let mut command = clang();
            command
                .arg(format!("--target={}", spec.llvm_triple()))
                .arg("-nostdlib");
            if spec.is_wasi() {
                command.args([
                    "-Wl,--export=_start",
                    "-Wl,--export=main",
                    "-Wl,--export=csxx_wasm_stdout_ptr",
                    "-Wl,--export=csxx_wasm_stdout_len",
                    "-Wl,--export-dynamic",
                ]);
            } else {
                command.args([
                    "-Wl,--no-entry",
                    "-Wl,--export=main",
                    "-Wl,--export=csxx_wasm_stdout_ptr",
                    "-Wl,--export=csxx_wasm_stdout_len",
                    "-Wl,--export-dynamic",
                    "-Wl,--allow-undefined",
                ]);
            }
            let result = command
                .args(objects)
                .arg("-o")
                .arg(staged)
                .output()
                .context(CLANG_ERROR)?;
            check(result, self.reserve_stdout)?;
            trace("link", "disabled", start);
            return Ok(true);
        }
        let mut command = clang();
        command
            .args(objects)
            .args(&self.flags.link)
            .arg("-o")
            .arg(staged);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let manifest = self
            .toolchain
            .as_ref()
            .filter(|_| objects.len() == 2 && self.flags.target.is_none_or(|t| t.is_host()))
            .and_then(|driver| links::Manifest::new(self, driver, objects, _installed, _release));
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(entry) = &manifest {
            if entry.current(_installed) {
                trace("link", "hit", start);
                return Ok(false);
            }
            entry.add_flags(&mut command);
        }
        let result = command.output().context(CLANG_ERROR)?;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let result = if manifest.is_some()
            && !result.status.success()
            && String::from_utf8_lossy(&result.stderr).contains(links::DEP_FLAG)
        {
            // Some host linkers cannot emit dependency records.
            clang()
                .args(objects)
                .args(&self.flags.link)
                .arg("-o")
                .arg(staged)
                .output()
                .context(CLANG_ERROR)?
        } else {
            result
        };
        let quiet = check(result, self.reserve_stdout)?;
        #[cfg(target_os = "macos")]
        let quiet = if !_release
            && self
                .flags
                .target
                .is_none_or(|t| (t.is_macos() || t.is_ios()) && !t.is_bare_metal())
        {
            // The driver runs dsymutil implicitly only when it owns the
            // temporary objects. Materialize line tables before deleting ours.
            let dsymutil = probe(clang().arg("--print-prog-name=dsymutil"))?;
            check(
                Command::new(dsymutil)
                    .arg(staged)
                    .output()
                    .context("starting dsymutil")?,
                self.reserve_stdout,
            )? && quiet
        } else {
            quiet
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let cacheable = quiet && manifest.is_some_and(|entry| entry.record(staged, objects));
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let cacheable = {
            let _ = quiet;
            false
        };
        trace("link", if cacheable { "miss" } else { "disabled" }, start);
        Ok(true)
    }
}

pub(super) fn compile_bitcode(
    ir: &str,
    release: bool,
    target: Option<TargetSpec>,
    memory_profile: crate::ast::MemoryProfile,
    target_cpu: Option<&str>,
    reserve_stdout: bool,
) -> Result<Vec<u8>> {
    let work = tempfile::tempdir()?;
    let out = work.path().join("module.bc");
    let opts = BuildOptions {
        release,
        reserve_stdout,
        target,
        target_cpu: target_cpu.map(str::to_owned),
        ..Default::default()
    };
    let features = Runtime {
        memory_profile,
        ..Default::default()
    };
    let flags = Flags::for_options(&opts, false, features);
    let mut cmd = clang();
    cmd.args(&flags.compile)
        .args([
            "-ffile-compilation-dir=.",
            "-Wno-override-module",
            "-c",
            "-emit-llvm",
            "-x",
            "ir",
            "-",
            "-o",
        ])
        .arg(&out);
    check(pipe(&mut cmd, ir.as_bytes())?, reserve_stdout)?;
    fs::read(&out).context("reading emitted LLVM bitcode")
}

pub(super) fn build(
    ir: &str,
    staged: &Path,
    installed: &Path,
    options: &BuildOptions,
    sources: &[PathBuf],
    features: Runtime,
    include: Option<&Path>,
) -> Result<bool> {
    if !options.sanitizers.is_empty() {
        let spec = options.target.unwrap_or_else(TargetSpec::host);
        ensure!(
            !spec.is_bare_metal() && !spec.is_wasm(),
            "--sanitize is not supported on bare-metal or WebAssembly targets"
        );
    }
    if let Some(pgo_path) = &options.pgo_use {
        ensure!(
            pgo_path.is_file(),
            "--pgo-use profile data file '{}' does not exist",
            pgo_path.display()
        );
    }
    let work = tempdir_in(staged.parent().unwrap())?;
    let native = !sources.is_empty();
    let flags = Flags::for_options(options, native, features);
    if options.emit_obj {
        let start = Instant::now();
        let toolchain = cache::enabled().then(|| flags.toolchain()).flatten();
        let build = Build {
            flags: &flags,
            reserve_stdout: options.reserve_stdout,
            toolchain,
            work: work.path(),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            link_plan: None,
        };
        let obj = build.object("object", ir.as_bytes(), &[], start)?;
        fs::copy(&obj, staged)?;
        return Ok(true);
    }
    let runtime = runtime_for_target(native, features, options.target);
    let start = Instant::now();
    let cross_needs_sysroot = options.target.is_some_and(|spec| {
        !spec.is_host()
            && !spec.is_wasm()
            && !spec.is_bare_metal()
            && !(cfg!(target_os = "macos") && (spec.is_macos() || spec.is_ios()))
            && env::var_os("CSXX_SYSROOT").is_none()
    });
    // The driver dry runs and C preprocessing do not depend on one
    // another. Run all three before looking up the two independent units.
    let (build, expanded) = thread::scope(|scope| {
        let probe = scope.spawn(|| cache::enabled().then(|| flags.toolchain()).flatten());
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let link_plan = scope.spawn(|| {
            if native || !cache::enabled() || options.target.is_some_and(|t| !t.is_host()) {
                return None;
            }
            let result = clang()
                .args(["-###", "/dev/null"])
                .args(&flags.link)
                .args(["-o", "-"])
                .output()
                .ok()?;
            result.status.success().then_some(result.stderr)
        });
        let expanded = scope.spawn(|| flags.expand(&runtime));
        let toolchain = probe.join().unwrap();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let link_plan = link_plan.join().unwrap();
        trace(
            "toolchain",
            if toolchain.is_some() {
                "measured"
            } else {
                "disabled"
            },
            start,
        );
        let build = Build {
            flags: &flags,
            reserve_stdout: options.reserve_stdout,
            toolchain,
            work: work.path(),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            link_plan,
        };
        (build, expanded.join().unwrap())
    });
    let expanded = match expanded {
        Ok(bytes) => bytes,
        Err(err) if cross_needs_sysroot => {
            let triple = options.target.unwrap().triple;
            return Err(err.context(format!(
                "cross-compiling an executable for '{triple}' requires target C headers and libraries (set CSXX_SYSROOT=/path/to/sysroot and optional CSXX_LINKER=lld, or pass --emit-obj)"
            )));
        }
        Err(err) => return Err(err),
    };
    let mut objects = thread::scope(|scope| -> Result<_> {
        let program = scope.spawn(|| build.object("object", ir.as_bytes(), &[], Instant::now()));
        let helpers = build.object("runtime", &expanded, &runtime, start);
        Ok(vec![program.join().unwrap()?, helpers?])
    })?;
    build.native(sources, include, &mut objects)?;
    match build.link(&objects, staged, installed, options.release) {
        Ok(linked) => Ok(linked),
        Err(err) if cross_needs_sysroot => {
            let triple = options.target.unwrap().triple;
            Err(err.context(format!(
                "cross-linking an executable for '{triple}' requires target libraries and a cross-linker (set CSXX_SYSROOT=/path/to/sysroot and optional CSXX_LINKER=lld, or pass --emit-obj)"
            )))
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_trim_standalone_release_programs_on_supported_linkers() {
        for (release, native) in [(true, false), (true, true), (false, false), (false, true)] {
            let flags = Flags::new(release, native, Runtime::default());
            let standalone = release && !native;
            assert_eq!(
                flags.link.iter().any(|f| f == "-Wl,-dead_strip"),
                standalone && cfg!(target_os = "macos")
            );
            for flag in ["-ffunction-sections", "-fdata-sections"] {
                assert_eq!(
                    flags.compile.iter().any(|f| f == flag),
                    standalone && cfg!(target_os = "linux")
                );
            }
            assert_eq!(
                flags.link.iter().any(|f| f == "-Wl,--gc-sections"),
                standalone && cfg!(target_os = "linux")
            );
        }
    }
}
