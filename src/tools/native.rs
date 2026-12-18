//! Keep generated LLVM, embedded runtime and user C in separate translation
//! units. A source edit should not re-optimize the entire runtime.
use super::{BuildOptions, MINGW_CLANG, Runtime, probe, runtime, selected_path, tool};
use crate::cache::{self, trace};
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

struct Flags {
    compile: Vec<&'static str>,
    link: Vec<&'static str>,
}

impl Flags {
    fn new(release: bool, native: bool, features: Runtime) -> Self {
        let mut compile = vec![if release { "-O2" } else { "-O0" }];
        if (features.tasks || features.queue || features.postgres) && cfg!(unix) {
            compile.push("-pthread");
        }
        let mut link = compile.clone();
        if !release && !cfg!(windows) {
            compile.push("-gline-tables-only");
        }
        // User-supplied C may have entry points outside our static call graph.
        if release && !native {
            if cfg!(target_os = "macos") {
                link.push("-Wl,-dead_strip");
            } else if cfg!(target_os = "linux") {
                compile.extend(["-ffunction-sections", "-fdata-sections"]);
                link.push("-Wl,--gc-sections");
            }
        }
        // csxx can be built with MSVC while the generated program targets MinGW.
        let mingw = cfg!(windows)
            && (cfg!(target_env = "gnu")
                || Path::new(clang().get_program())
                    .file_name()
                    .is_some_and(|n| n == MINGW_CLANG));
        if (features.listener || features.postgres) && cfg!(windows) {
            if mingw {
                link.push("-lws2_32");
            } else {
                link.extend(["-Xlinker", "ws2_32.lib"]);
            }
        }
        if features.http {
            if cfg!(windows) && !mingw {
                link.extend(["-Xlinker", "winhttp.lib"]);
            } else if cfg!(windows) {
                link.push("-lwinhttp");
            } else {
                link.push("-lcurl");
            }
        }
        if cfg!(target_os = "linux") {
            link.push("-lm");
        }
        if features.sqlite && cfg!(unix) {
            link.push("-lsqlite3");
        }
        if (features.listener || features.postgres) && cfg!(target_os = "linux") {
            link.push("-ldl");
        }
        if mingw {
            link.push("-lshell32");
        }
        Self { compile, link }
    }

    fn compiler(&self, language: &str) -> Command {
        let mut command = clang();
        // Both generated units are stdin snapshots. Their source locations
        // already live in DIFile nodes or preprocessor markers. Keep the
        // project cwd out of otherwise identical runtime objects.
        command.args(&self.compile).args([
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
            "{inputs:?} {} {:?} {:?}",
            metadata.len(),
            metadata.modified().ok()?,
            self.compile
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
        let output = self
            .work
            .join(stage)
            .with_extension(if cfg!(windows) { "obj" } else { "o" });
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
            .filter(|_| objects.len() == 2)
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
        let quiet = if !_release {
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

pub(super) fn build(
    ir: &str,
    staged: &Path,
    installed: &Path,
    options: BuildOptions,
    sources: &[PathBuf],
    features: Runtime,
    include: Option<&Path>,
) -> Result<bool> {
    let work = tempdir_in(staged.parent().unwrap())?;
    let native = !sources.is_empty();
    let flags = Flags::new(options.release, native, features);
    let runtime = runtime(native, features);
    let start = Instant::now();
    // The driver dry runs and C preprocessing do not depend on one
    // another. Run all three before looking up the two independent units.
    let (build, expanded) = thread::scope(|scope| {
        let probe = scope.spawn(|| cache::enabled().then(|| flags.toolchain()).flatten());
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let link_plan = scope.spawn(|| {
            if native || !cache::enabled() {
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
    let expanded = expanded?;
    let mut objects = thread::scope(|scope| -> Result<_> {
        let program = scope.spawn(|| build.object("object", ir.as_bytes(), &[], Instant::now()));
        let helpers = build.object("runtime", &expanded, &runtime, start);
        Ok(vec![program.join().unwrap()?, helpers?])
    })?;
    build.native(sources, include, &mut objects)?;
    build.link(&objects, staged, installed, options.release)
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
                flags.link.contains(&"-Wl,-dead_strip"),
                standalone && cfg!(target_os = "macos")
            );
            for flag in ["-ffunction-sections", "-fdata-sections"] {
                assert_eq!(
                    flags.compile.contains(&flag),
                    standalone && cfg!(target_os = "linux")
                );
            }
            assert_eq!(
                flags.link.contains(&"-Wl,--gc-sections"),
                standalone && cfg!(target_os = "linux")
            );
        }
    }
}
