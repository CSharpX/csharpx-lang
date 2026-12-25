//! File-watching loop for `csxx watch` (`run`, `test`, `check`, `build`).
use crate::{BuildArgs, BuildMode, Input, Project, Snapshot, cache, compile};
use anyhow::{Context, Result, bail, ensure};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode},
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchKind {
    Run,
    Test,
    Check,
    Build,
}

impl WatchKind {
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "run" => Some(Self::Run),
            "test" => Some(Self::Test),
            "check" => Some(Self::Check),
            "build" => Some(Self::Build),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Test => "test",
            Self::Check => "check",
            Self::Build => "build",
        }
    }
}

pub struct WatchOptions {
    pub kind: WatchKind,
    pub path: Option<PathBuf>,
    pub release: bool,
    pub args: Vec<OsString>,
    pub poll_ms: u64,
    pub max_runs: Option<usize>,
}

fn fingerprint_state(path: Option<&Path>) -> ([u8; 32], bool) {
    let files = Project::watched_files(path);
    let mut material = Vec::new();
    let mut transient = files.is_empty();
    for file in files {
        material.extend_from_slice(file.as_os_str().as_encoded_bytes());
        material.push(0);
        match fs::read(&file) {
            Ok(bytes) => {
                if bytes.is_empty() {
                    transient = true;
                }
                material.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
                material.extend_from_slice(&bytes);
            }
            Err(_) => {
                transient = true;
                material.extend_from_slice(&u64::MAX.to_le_bytes());
            }
        }
    }
    (cache::digest(&[&material]), transient)
}

/// Detect a change from `prev` and wait briefly for non-atomic `O_TRUNC` + `write`
/// saves to settle so `csxx watch` does not compile a half-written empty buffer.
fn detect_settled_change(path: Option<&Path>, prev: [u8; 32], poll: Duration) -> Option<[u8; 32]> {
    let (mut candidate, _) = fingerprint_state(path);
    if candidate == prev {
        return None;
    }
    let settle = poll.max(Duration::from_millis(40));
    let mut stable_ticks = 0usize;
    for _ in 0..16 {
        thread::sleep(settle);
        let (next, next_transient) = fingerprint_state(path);
        if next == prev {
            return None;
        }
        if next == candidate {
            stable_ticks += 1;
            let required = if next_transient { 3 } else { 1 };
            if stable_ticks >= required {
                return Some(next);
            }
        } else {
            candidate = next;
            stable_ticks = 0;
        }
    }
    Some(candidate)
}

fn build_args(path: &Option<PathBuf>, release: bool) -> BuildArgs {
    BuildArgs {
        input: Input { path: path.clone() },
        project: None,
        release,
        configuration: None,
        target: None,
        runtime: None,
        emit_obj: false,
        emit_csxxlib: false,
        memory_profile: None,
        no_gc: false,
        bare_metal: false,
        linker_script: None,
        cpu: None,
        lto: None,
        pgo_generate: None,
        pgo_use: None,
        sanitize: None,
        output: None,
    }
}

fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

pub fn run(options: WatchOptions) -> Result<ExitCode> {
    ensure!(options.poll_ms >= 10, "--poll-ms must be at least 10");
    if let Some(max) = options.max_runs {
        ensure!(max >= 1, "--max-runs must be at least 1");
    }
    ensure!(
        options.args.is_empty() || options.kind == WatchKind::Run,
        "program arguments after `--` are only supported with `csxx watch` or `csxx watch run`"
    );

    // Validate that the target directory or file exists up front.
    let target_display = options
        .path
        .as_deref()
        .unwrap_or(Path::new("."))
        .display()
        .to_string();
    let check_path = std::path::absolute(options.path.as_deref().unwrap_or(Path::new(".")))?;
    if !check_path.exists() {
        bail!("cannot inspect {}", check_path.display());
    }

    let poll = Duration::from_millis(options.poll_ms);
    let mut runs = 0usize;
    let mut last_code = ExitCode::SUCCESS;

    eprintln!(
        "csxx watch: watching {} ({})",
        target_display,
        options.kind.label()
    );

    let (mut stamp, _) = fingerprint_state(options.path.as_deref());
    loop {
        runs += 1;

        match options.kind {
            WatchKind::Check => {
                match Project::load_for_check(options.path.as_deref()).and_then(|proj| {
                    Snapshot::load(&proj)?.check(proj.is_library)?;
                    Ok((proj.name, proj.files.len()))
                }) {
                    Ok((name, count)) => {
                        eprintln!("Checked {name} ({count} source files)");
                        last_code = ExitCode::SUCCESS;
                    }
                    Err(error) => {
                        eprintln!("csxx watch: {error:#}");
                        last_code = ExitCode::FAILURE;
                    }
                }
            }
            WatchKind::Build => {
                match compile(
                    build_args(&options.path, options.release),
                    BuildMode::Application,
                    None,
                ) {
                    Ok(exe) => {
                        eprintln!("Built {}", exe.display());
                        last_code = ExitCode::SUCCESS;
                    }
                    Err(error) => {
                        eprintln!("csxx watch: {error:#}");
                        last_code = ExitCode::FAILURE;
                    }
                }
            }
            WatchKind::Test => {
                match compile(
                    build_args(&options.path, options.release),
                    BuildMode::Tests,
                    None,
                ) {
                    Ok(exe) => {
                        let status = Command::new(exe).status().context("starting tests")?;
                        last_code = ExitCode::from(status.code().unwrap_or(1) as u8);
                    }
                    Err(error) => {
                        eprintln!("csxx watch: {error:#}");
                        last_code = ExitCode::FAILURE;
                    }
                }
            }
            WatchKind::Run => {
                match compile(
                    build_args(&options.path, options.release),
                    BuildMode::Application,
                    None,
                ) {
                    Ok(exe) => {
                        let mut child = Command::new(&exe)
                            .args(&options.args)
                            .spawn()
                            .with_context(|| format!("starting {}", exe.display()))?;
                        let restarted = loop {
                            if let Some(status) = child.try_wait().context("waiting on process")? {
                                last_code = ExitCode::from(status.code().unwrap_or(1) as u8);
                                break false;
                            }
                            thread::sleep(poll);
                            if let Some(settled) =
                                detect_settled_change(options.path.as_deref(), stamp, poll)
                            {
                                stamp = settled;
                                terminate(&mut child);
                                eprintln!("csxx watch: file change detected, restarting...");
                                break true;
                            }
                        };
                        if restarted {
                            if options.max_runs.is_some_and(|max| runs >= max) {
                                return Ok(last_code);
                            }
                            continue;
                        }
                    }
                    Err(error) => {
                        eprintln!("csxx watch: {error:#}");
                        last_code = ExitCode::FAILURE;
                    }
                }
            }
        }

        if options.max_runs.is_some_and(|max| runs >= max) {
            return Ok(last_code);
        }

        loop {
            thread::sleep(poll);
            if let Some(settled) = detect_settled_change(options.path.as_deref(), stamp, poll) {
                stamp = settled;
                eprintln!("csxx watch: file change detected, rebuilding...");
                break;
            }
        }
    }
}
