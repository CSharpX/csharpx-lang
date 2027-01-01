mod ast;
mod cache;
mod csxxlib;
mod frontend;
mod functional;
mod fuzz;
mod generators;
mod generics;
mod gpu;
mod hir;
mod llvm;
mod namespaces;
mod native_abi;
mod packages;
mod parser;
mod project;
mod proof;
mod sema;
mod split_views;
mod stdlib;
mod symbols;
mod target;
mod tools;
mod tuples;
mod watch;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use frontend::Snapshot;
use project::{NewOptions, Project};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Bypass all build cache reads and writes for this command.
    #[arg(long, global = true)]
    no_cache: bool,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Compile portable CSharpX kernels for CUDA, Ascend or a CPU reference (experimental).
    Gpu(gpu::Options),
    /// Create a CSharpX project from a template (console, classlib, list).
    New {
        /// Template short name (console, classlib, list) or project directory.
        first: Option<String>,
        /// Target directory when a template short name is provided first.
        second: Option<PathBuf>,
        /// Output directory for the generated project (default: current directory or --name).
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Name for the generated project (default: output directory name).
        #[arg(short = 'n', long = "name")]
        name: Option<String>,
        /// Generate an explicit Program.Main entry point instead of top-level statements.
        #[arg(long = "use-program-main")]
        use_program_main: bool,
        /// Generate a class library with a sample test.
        #[arg(long)]
        lib: bool,
        /// List available project templates.
        #[arg(long)]
        list: bool,
    },
    /// Pack an independent library as a portable source archive.
    Pack {
        #[command(flatten)]
        input: Input,
        /// Exact package version (e.g. 1.0.0).
        #[arg(long)]
        version: String,
        /// Output directory (default: bin/packages in the library).
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
    /// Fetch missing packages and verify the pinned dependency graph.
    Restore {
        #[command(flatten)]
        input: Input,
        /// Require an up-to-date csxx.lock without modifying it.
        #[arg(long)]
        locked: bool,
        /// Package registry index path or HTTPS URL.
        #[arg(short = 's', long, visible_alias = "source")]
        registry: Option<String>,
    },
    /// Add a package (`csxx add package <ID>`) or local library (`csxx add reference <PATH>`).
    Add {
        /// Target (`package`, `reference`, project path, package ID, .csxxpkg, or .csxxproj).
        #[arg(required = true, num_args = 1..=3)]
        targets: Vec<String>,
        /// Expected SHA-256, required for direct HTTPS package URLs.
        #[arg(long)]
        sha256: Option<String>,
        /// Semantic version or range when adding a package.
        #[arg(short = 'v', long)]
        version: Option<String>,
        /// Package registry index path or HTTPS URL.
        #[arg(short = 's', long, visible_alias = "source")]
        registry: Option<String>,
        /// Project directory or manifest to edit (default: current directory).
        #[arg(short = 'p', long)]
        project: Option<PathBuf>,
    },
    /// Parse and type-check without invoking LLVM.
    Check {
        #[command(flatten)]
        input: Input,
        /// Target architecture triple or RID for conditional compilation (#if).
        #[arg(short = 'r', long, visible_alias = "runtime")]
        target: Option<String>,
        /// Memory management profile (`managed`, `hybrid`, `freestanding`, or `kernel`).
        #[arg(long)]
        memory_profile: Option<String>,
        /// Compile without the managed GC runtime (shorthand for `--memory-profile freestanding`).
        #[arg(long)]
        no_gc: bool,
        /// Compile for the zero-libc Kernel runtime (shorthand for `--memory-profile kernel`).
        #[arg(long)]
        bare_metal: bool,
    },
    /// Prove all annotated methods in a source file or project.
    Prove {
        #[command(flatten)]
        input: Input,
        #[command(flatten)]
        options: proof::Options,
        /// Target architecture triple or RID for conditional compilation (#if).
        #[arg(short = 'r', long, visible_alias = "runtime")]
        target: Option<String>,
        /// Memory management profile (`managed`, `hybrid`, `freestanding`, or `kernel`).
        #[arg(long)]
        memory_profile: Option<String>,
        /// Verify under the Freestanding (--no-gc) profile.
        #[arg(long)]
        no_gc: bool,
        /// Verify under the zero-libc Kernel (--bare-metal) profile.
        #[arg(long)]
        bare_metal: bool,
        /// Print a machine-readable success or failure report.
        #[arg(long)]
        json: bool,
    },
    /// Run coverage-guided evolutionary fuzzing against a [FuzzTarget] static method.
    Fuzz {
        #[command(flatten)]
        input: Input,
        /// Select a specific [FuzzTarget] method (`Method` or `Class.Method`).
        #[arg(long)]
        target: Option<String>,
        /// Maximum number of mutated executions (default: 10000).
        #[arg(long, default_value_t = 10000)]
        runs: u64,
        /// Maximum input byte length (default: 4096).
        #[arg(long, default_value_t = 4096)]
        max_len: u32,
        /// Deterministic PRNG seed.
        #[arg(long)]
        seed: Option<u64>,
        /// Directory for initial and newly discovered corpus inputs.
        #[arg(long)]
        corpus: Option<PathBuf>,
        /// Directory where crash-* reproducer inputs are written.
        #[arg(long)]
        artifacts: Option<PathBuf>,
        /// Replay a single saved crash/corpus file instead of mutating.
        #[arg(long)]
        repro: Option<PathBuf>,
        /// Optional Clang sanitizers (`address`, `thread`, `undefined`, comma-separated).
        #[arg(long)]
        sanitize: Option<String>,
        /// Memory management profile (`managed`, `hybrid`, or `freestanding`).
        #[arg(long)]
        memory_profile: Option<String>,
        /// Fuzz without the managed GC runtime (shorthand for `--memory-profile freestanding`).
        #[arg(long)]
        no_gc: bool,
    },
    /// Print source declarations and locations as JSON for editor tools.
    Symbols(Input),
    /// Print unoptimized LLVM IR to stdout.
    EmitIr {
        #[command(flatten)]
        input: Input,
        /// Target architecture triple or RID (e.g. linux-arm64, wasm32-unknown-unknown).
        #[arg(short = 'r', long, visible_alias = "runtime")]
        target: Option<String>,
        /// Memory management profile (`managed`, `hybrid`, `freestanding`, or `kernel`).
        #[arg(long)]
        memory_profile: Option<String>,
        /// Compile without the managed GC runtime (shorthand for `--memory-profile freestanding`).
        #[arg(long)]
        no_gc: bool,
        /// Compile for the zero-libc Kernel runtime (shorthand for `--memory-profile kernel`).
        #[arg(long)]
        bare_metal: bool,
    },
    /// Print a C header for the project's scalar native imports.
    EmitHeader(Input),
    /// Verify the host C and LLVM layout of a flat numeric struct and print JSON.
    Abi {
        #[command(flatten)]
        input: Input,
        /// Fully qualified name of a non-generic struct.
        #[arg(long = "struct", value_name = "NAME")]
        name: String,
    },
    /// Build a native executable or cross-target object. Use --print-path to locate it.
    Build {
        #[command(flatten)]
        build: BuildArgs,
        /// Require successful contract proofs before emitting native code.
        #[arg(long)]
        prove: bool,
        #[command(flatten)]
        checks: proof::Options,
        /// Write only the absolute executable path to stdout after a successful build.
        #[arg(long, conflicts_with = "json")]
        print_path: bool,
        /// Write the absolute executable path and build profile as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Publish a self-contained native AOT binary (defaults to Release optimizations).
    Publish {
        #[command(flatten)]
        build: BuildArgs,
        /// Strip symbol table entries from the staged native binary where supported.
        #[arg(long)]
        strip: bool,
        /// Require successful contract proofs before publishing.
        #[arg(long)]
        prove: bool,
        #[command(flatten)]
        checks: proof::Options,
        /// Write only the absolute published executable path to stdout.
        #[arg(long, conflicts_with = "json")]
        print_path: bool,
        /// Write the absolute executable path, absolute output folder, and profile as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run public static bool TestName() methods in a separate executable.
    Test(BuildArgs),
    /// Build, then run the native executable.
    Run {
        #[command(flatten)]
        build: BuildArgs,
        /// Arguments to pass to the program after --.
        #[arg(last = true)]
        args: Vec<std::ffi::OsString>,
    },
    /// Watch project sources and automatically re-run `run`, `test`, `check`, or `build`.
    Watch {
        /// Optional action (`run`, `test`, `check`, `build`) or project path.
        first: Option<String>,
        /// Optional project path when an action (`run`, `test`, `check`, `build`) is given first.
        second: Option<PathBuf>,
        /// Project directory or .csxxproj file to watch.
        #[arg(short = 'p', long)]
        project: Option<PathBuf>,
        /// Enable LLVM optimizations (-O2).
        #[arg(long)]
        release: bool,
        /// Build configuration (`Debug` or `Release`).
        #[arg(short = 'c', long)]
        configuration: Option<String>,
        /// Polling interval in milliseconds (default: 250).
        #[arg(long, default_value_t = 250)]
        poll_ms: u64,
        /// Exit after running at most N iterations (useful for CI and scripts).
        #[arg(long)]
        max_runs: Option<usize>,
        /// Arguments forwarded to the executable in `watch` / `watch run` mode after `--`.
        #[arg(last = true)]
        args: Vec<std::ffi::OsString>,
    },
    /// Format CSharpX files using clang-format in C# mode.
    Fmt {
        #[command(flatten)]
        input: Input,
        /// Fail on formatting differences without modifying files.
        #[arg(long)]
        check: bool,
    },
    /// Remove compiled project outputs (`bin` and `obj`) and/or the build cache.
    Clean {
        #[command(flatten)]
        input: Input,
        /// Project directory or .csxxproj file to clean (alias matching `dotnet --project`).
        #[arg(long)]
        project: Option<PathBuf>,
        /// Clean only Release configuration outputs.
        #[arg(long)]
        release: bool,
        /// Build configuration to clean (`Debug` or `Release`; omit to clean all profiles).
        #[arg(short = 'c', long)]
        configuration: Option<String>,
        /// Target architecture triple or RID to clean (omit to clean all targets).
        #[arg(short = 'r', long, visible_alias = "runtime")]
        target: Option<String>,
        /// Clean the shared incremental build cache.
        #[arg(long)]
        cache: bool,
        /// Clean both project outputs (`bin` and `obj`) and the shared build cache.
        #[arg(long)]
        all: bool,
        /// Write a structured cleanup report as JSON to stdout.
        #[arg(long)]
        json: bool,
    },
    /// Show tool versions and test native compilation.
    Doctor {
        /// Write a structured toolchain report to stdout.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Clone)]
pub(crate) struct Input {
    /// A .csxx file, .csxxproj, or project directory (default: current).
    pub(crate) path: Option<PathBuf>,
}

#[derive(Args, Clone)]
pub(crate) struct BuildArgs {
    #[command(flatten)]
    pub(crate) input: Input,
    /// Project directory or .csxxproj file to build/run (alias matching `dotnet --project`).
    #[arg(long)]
    pub(crate) project: Option<PathBuf>,
    /// Enable LLVM optimizations (-O2).
    #[arg(long)]
    pub(crate) release: bool,
    /// Build configuration (`Debug` or `Release`).
    #[arg(short = 'c', long)]
    pub(crate) configuration: Option<String>,
    /// Cross-compile for a target architecture triple or RID (e.g. aarch64-unknown-linux-gnu, linux-arm64, wasm32).
    #[arg(long)]
    pub(crate) target: Option<String>,
    /// Target Runtime Identifier or triple (alias matching `dotnet -r|--runtime`).
    #[arg(short = 'r', long)]
    pub(crate) runtime: Option<String>,
    /// Emit a relocatable target object file (.o/.obj) without running the target OS linker.
    #[arg(long)]
    pub(crate) emit_obj: bool,
    /// Emit a precompiled CSharpX library bundle (.csxxlib) containing checked declarations and LLVM bitcode.
    #[arg(long, conflicts_with = "emit_obj")]
    pub(crate) emit_csxxlib: bool,
    /// Memory management profile (`managed`, `hybrid`, `freestanding`, or `kernel`).
    #[arg(long)]
    pub(crate) memory_profile: Option<String>,
    /// Compile without the managed GC runtime (shorthand for `--memory-profile freestanding`).
    #[arg(long)]
    pub(crate) no_gc: bool,
    /// Compile with the zero-libc Kernel runtime (shorthand for `--memory-profile kernel`).
    #[arg(long)]
    pub(crate) bare_metal: bool,
    /// Custom linker script (-Wl,-T,<PATH>) for bare-metal targets.
    #[arg(long)]
    pub(crate) linker_script: Option<PathBuf>,
    /// Target CPU model or microarchitecture level (e.g. `native`, `x86-64-v3`, `apple-m1`).
    #[arg(long)]
    pub(crate) cpu: Option<String>,
    /// Link-Time Optimization mode (`thin` or `full`).
    #[arg(long)]
    pub(crate) lto: Option<String>,
    /// Emit LLVM instrumentation for Profile-Guided Optimization (optional output path/pattern).
    #[arg(
        long,
        value_name = "PATH",
        num_args = 0..=1,
        default_missing_value = "",
        conflicts_with = "pgo_use"
    )]
    pub(crate) pgo_generate: Option<String>,
    /// Optimize using merged LLVM PGO profile data (`.profdata`).
    #[arg(long, value_name = "PATH")]
    pub(crate) pgo_use: Option<PathBuf>,
    /// Enable Clang runtime sanitizers (`address`, `thread`, `undefined`, comma-separated).
    #[arg(long, value_name = "LIST")]
    pub(crate) sanitize: Option<String>,
    /// Copy the compiled output artifact(s) into a custom directory.
    #[arg(short = 'o', long)]
    pub(crate) output: Option<PathBuf>,
}

impl Input {
    fn load(&self) -> Result<Project> {
        Project::load(self.path.as_deref())
    }
}

impl BuildArgs {
    fn effective_path(&self) -> Result<Option<&Path>> {
        if self.input.path.is_some() && self.project.is_some() {
            bail!("specify either a positional project path or --project, not both");
        }
        Ok(self.project.as_deref().or(self.input.path.as_deref()))
    }

    fn effective_release(&self, default_release: bool) -> Result<bool> {
        if let Some(cfg) = &self.configuration {
            if cfg.eq_ignore_ascii_case("release") {
                return Ok(true);
            }
            if cfg.eq_ignore_ascii_case("debug") {
                ensure!(
                    !self.release,
                    "--release conflicts with --configuration Debug"
                );
                return Ok(false);
            }
            bail!("unsupported configuration '{cfg}' (expected Debug or Release)");
        }
        Ok(self.release || default_release)
    }

    fn effective_target(&self) -> Result<Option<target::TargetSpec>> {
        if self.target.is_some() && self.runtime.is_some() {
            bail!("specify either --target or --runtime (-r), not both");
        }
        self.target
            .as_deref()
            .or(self.runtime.as_deref())
            .map(target::TargetSpec::parse)
            .transpose()
    }

    fn effective_memory_profile(&self) -> Result<Option<ast::MemoryProfile>> {
        parse_memory_profile(self.memory_profile.as_deref(), self.no_gc, self.bare_metal)
    }
}

fn parse_memory_profile(
    profile: Option<&str>,
    no_gc: bool,
    bare_metal: bool,
) -> Result<Option<ast::MemoryProfile>> {
    ensure!(
        !(no_gc && bare_metal),
        "--no-gc conflicts with --bare-metal (choose freestanding or kernel)"
    );
    match (profile, no_gc, bare_metal) {
        (None, false, false) => Ok(None),
        (None, true, false) => Ok(Some(ast::MemoryProfile::Freestanding)),
        (None, false, true) => Ok(Some(ast::MemoryProfile::Kernel)),
        (None, true, true) => unreachable!(),
        (Some(raw), no_gc_flag, bare_flag) => {
            let parsed = ast::MemoryProfile::parse(raw).ok_or_else(|| {
                anyhow::anyhow!(
                    "unsupported memory profile '{raw}' (expected managed, hybrid, freestanding, or kernel)"
                )
            })?;
            ensure!(
                !no_gc_flag || parsed == ast::MemoryProfile::Freestanding,
                "--no-gc conflicts with --memory-profile {}",
                parsed.as_str()
            );
            ensure!(
                !bare_flag || parsed == ast::MemoryProfile::Kernel,
                "--bare-metal conflicts with --memory-profile {}",
                parsed.as_str()
            );
            Ok(Some(parsed))
        }
    }
}

fn apply_target_profile(
    project: &mut Project,
    explicit_cli: Option<ast::MemoryProfile>,
    target: Option<target::TargetSpec>,
) -> Result<()> {
    if let Some(mem) = explicit_cli {
        project.memory_profile = mem;
    } else if target.is_some_and(|t| t.is_bare_metal()) && !project.memory_profile.is_no_gc() {
        project.memory_profile = ast::MemoryProfile::Kernel;
    }
    if let Some(spec) = target
        && spec.is_bare_metal()
        && project.memory_profile != ast::MemoryProfile::Kernel
    {
        bail!(
            "error CSXX4010: bare-metal target '{}' requires Kernel runtime profile (--bare-metal or --memory-profile kernel)",
            spec.triple
        );
    }
    Ok(())
}

fn parse_configuration(release_flag: bool, configuration: Option<&str>) -> Result<bool> {
    if let Some(cfg) = configuration {
        if cfg.eq_ignore_ascii_case("release") {
            return Ok(true);
        }
        if cfg.eq_ignore_ascii_case("debug") {
            ensure!(
                !release_flag,
                "--release conflicts with --configuration Debug"
            );
            return Ok(false);
        }
        bail!("unsupported configuration '{cfg}' (expected Debug or Release)");
    }
    Ok(release_flag)
}

#[allow(dead_code)]
fn check_files(files: Vec<ast::File>, mode: sema::Mode) -> Result<hir::Program> {
    check_files_with_profile(files, mode, ast::MemoryProfile::Managed)
}

fn check_files_with_profile(
    mut files: Vec<ast::File>,
    mode: sema::Mode,
    memory_profile: ast::MemoryProfile,
) -> Result<hir::Program> {
    cache::measured("lower", || functional::lower(&mut files))?;
    let mut program = generics::check_with_profile(files, mode, memory_profile)?;
    cache::measured("optimize", || frontend::optimize(&mut program));
    Ok(program)
}

pub(crate) enum BuildMode {
    Application,
    Tests,
    Report,
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn stage_output(
    built: &Path,
    destination_dir: &Path,
    release: bool,
    strip: bool,
) -> Result<PathBuf> {
    fs::create_dir_all(destination_dir)
        .with_context(|| format!("creating {}", destination_dir.display()))?;
    let filename = built.file_name().context("missing output file name")?;
    let staged = destination_dir.join(filename);
    if built.canonicalize().ok() != staged.canonicalize().ok() {
        fs::copy(built, &staged)
            .with_context(|| format!("copying {} to {}", built.display(), staged.display()))?;
    }
    if !release
        && !strip
        && let Some(parent) = built.parent()
    {
        let stem = built
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let pdb = parent.join(format!("{stem}.pdb"));
        if pdb.is_file() {
            let dst_pdb = destination_dir.join(format!("{stem}.pdb"));
            if pdb.canonicalize().ok() != dst_pdb.canonicalize().ok() {
                let _ = fs::copy(&pdb, dst_pdb);
            }
        }
        let dsym = parent.join(format!("{stem}.dSYM"));
        if dsym.is_dir() {
            let dst_dsym = destination_dir.join(format!("{stem}.dSYM"));
            if dsym.canonicalize().ok() != dst_dsym.canonicalize().ok() {
                let _ = copy_dir_all(&dsym, &dst_dsym);
            }
        }
    }
    if strip {
        #[cfg(unix)]
        {
            let mut cmd = Command::new("strip");
            if cfg!(target_os = "macos") {
                cmd.arg("-x");
            }
            let status = cmd
                .arg(&staged)
                .status()
                .context("invoking `strip` on published executable")?;
            ensure!(status.success(), "`strip` failed on {}", staged.display());
        }
    }
    Ok(staged)
}

pub(crate) fn compile(
    options: BuildArgs,
    mode: BuildMode,
    proof: Option<&proof::Options>,
) -> Result<PathBuf> {
    compile_with_default_profile(options, mode, proof, false)
}

fn compile_with_default_profile(
    options: BuildArgs,
    mode: BuildMode,
    proof: Option<&proof::Options>,
    default_release: bool,
) -> Result<PathBuf> {
    if proof.is_some() {
        cache::disable();
    }
    let release = options.effective_release(default_release)?;
    let parsed_target = options.effective_target()?;
    let input_path = options.effective_path()?.map(Path::to_path_buf);
    let tests = matches!(mode, BuildMode::Tests);
    let reserve_stdout = matches!(mode, BuildMode::Report);
    if tests {
        ensure!(
            !options.emit_obj && !options.emit_csxxlib && parsed_target.is_none_or(|t| t.is_host()),
            "`csxx test` executes on the host and cannot be combined with --emit-obj, --emit-csxxlib, or a non-host --target"
        );
    }
    let mut project = if tests || options.emit_csxxlib {
        Project::load_for_check(input_path.as_deref())?
    } else {
        Project::load(input_path.as_deref())?
    };
    apply_target_profile(
        &mut project,
        options.effective_memory_profile()?,
        parsed_target,
    )?;
    if options.emit_csxxlib {
        ensure!(
            proof.is_none(),
            "--emit-csxxlib cannot be combined with --prove (run `csxx prove` separately)"
        );
        let snapshot = Snapshot::load_for_target(&project, parsed_target)?;
        return csxxlib::emit(
            &project,
            &snapshot,
            release,
            parsed_target,
            options.output.as_deref(),
            reserve_stdout,
        );
    }
    let lto = options
        .lto
        .as_deref()
        .map(tools::LtoMode::parse)
        .transpose()?;
    let sanitizers = tools::parse_sanitizers(options.sanitize.as_deref())?;
    let native = tools::BuildOptions {
        release,
        reserve_stdout,
        target: parsed_target,
        emit_obj: options.emit_obj,
        linker_script: options
            .linker_script
            .clone()
            .or_else(|| project.linker_script.clone()),
        target_cpu: options.cpu.clone().or_else(|| project.target_cpu.clone()),
        lto,
        pgo_generate: options.pgo_generate.clone(),
        pgo_use: options.pgo_use.clone(),
        sanitizers,
        fuzz_coverage: false,
    };
    let mode = if tests {
        project.name.push_str(".tests");
        sema::Mode::Tests(&project.own_files)
    } else {
        sema::Mode::Application
    };
    let snapshot = Snapshot::load_for_target(&project, parsed_target)?;
    let native_sources = !project.native_sources.is_empty();
    let product = if let Some(checks) = proof {
        if checks.elf {
            ensure!(
                !options.emit_obj
                    && parsed_target.is_none_or(|t| t.triple == "x86_64-unknown-linux-gnu"),
                "--prove --elf produces a freestanding Linux x86_64 ELF only"
            );
            return proof::build_elf(&snapshot, &project, checks, release);
        }
        proof::gate(
            &snapshot,
            mode,
            release,
            native_sources,
            checks,
            parsed_target,
        )?
    } else {
        snapshot.product_for_target(mode, release, native_sources, parsed_target)?
    };
    let built = tools::build(
        &project,
        &product.ir,
        native,
        product.features,
        product.header.as_deref(),
    )?;
    if let Some(out_dir) = &options.output {
        stage_output(&built, out_dir, release, false)
    } else {
        Ok(built)
    }
}

fn print_new_templates() {
    println!("These templates matched your input:\n");
    println!(
        "{:<22} {:<12} {:<10} Tags",
        "Template Name", "Short Name", "Language"
    );
    println!(
        "{:<22} {:<12} {:<10} --------------",
        "---------------------", "----------", "--------"
    );
    println!(
        "{:<22} {:<12} {:<10} Common/Console",
        "Console App", "console", "[C#]"
    );
    println!(
        "{:<22} {:<12} {:<10} Common/Library",
        "Class Library", "classlib", "[C#]"
    );
}

#[allow(clippy::too_many_arguments)]
fn run_new(
    first: Option<String>,
    second: Option<PathBuf>,
    output: Option<PathBuf>,
    name: Option<String>,
    use_program_main: bool,
    lib_flag: bool,
    list_flag: bool,
) -> Result<()> {
    if list_flag || first.as_deref() == Some("list") {
        ensure!(
            second.is_none()
                && output.is_none()
                && name.is_none()
                && !use_program_main
                && !lib_flag,
            "`csxx new list` does not accept template creation options"
        );
        print_new_templates();
        return Ok(());
    }

    let (library, positional_dir) = match first.as_deref() {
        Some("console") => {
            ensure!(!lib_flag, "cannot combine template 'console' with --lib");
            (false, second)
        }
        Some("classlib" | "lib") => (true, second),
        Some(dir_or_template) => {
            ensure!(
                second.is_none(),
                "unknown template '{dir_or_template}' (supported templates: console, classlib, list)"
            );
            (lib_flag, Some(PathBuf::from(dir_or_template)))
        }
        None => (lib_flag, None),
    };

    ensure!(
        !(positional_dir.is_some() && output.is_some()),
        "specify either a directory argument or -o/--output, not both"
    );
    let directory = output
        .or(positional_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    let created = Project::create_with_options(NewOptions {
        directory: &directory,
        name: name.as_deref(),
        library,
        use_program_main,
    })?;
    let shown = if directory == Path::new(".") {
        created.display().to_string()
    } else {
        directory.display().to_string()
    };
    eprintln!("Created {shown}");
    Ok(())
}

fn run_add(
    targets: Vec<String>,
    project: Option<PathBuf>,
    sha256: Option<String>,
    version: Option<String>,
    registry: Option<String>,
) -> Result<()> {
    enum Kind {
        Auto,
        Package,
        Reference,
    }
    let (proj_override, kind, reference) = match targets.as_slice() {
        [single] => {
            ensure!(
                !matches!(single.as_str(), "package" | "reference"),
                "`csxx add {single}` requires a target name or path"
            );
            (None, Kind::Auto, single.as_str())
        }
        [verb, target] if verb == "package" => (None, Kind::Package, target.as_str()),
        [verb, target] if verb == "reference" => (None, Kind::Reference, target.as_str()),
        [proj, verb, target] if verb == "package" => {
            (Some(PathBuf::from(proj)), Kind::Package, target.as_str())
        }
        [proj, verb, target] if verb == "reference" => {
            (Some(PathBuf::from(proj)), Kind::Reference, target.as_str())
        }
        _ => bail!(
            "expected `csxx add package <ID>`, `csxx add reference <PATH>`, or `csxx add <TARGET>`"
        ),
    };
    ensure!(
        !(proj_override.is_some() && project.is_some()),
        "specify the target project either positionally or via --project, not both"
    );
    let target_project = project.or(proj_override);
    let is_ref = match kind {
        Kind::Reference => true,
        Kind::Package => false,
        Kind::Auto => reference.ends_with(".csxxproj") && !reference.contains("://"),
    };
    if is_ref {
        ensure!(
            sha256.is_none() && version.is_none() && registry.is_none(),
            "--sha256, --version, and --registry/--source apply to packages only"
        );
        Project::add_reference(target_project.as_deref(), Path::new(reference))?;
    } else {
        Project::add_package_with_options(
            target_project.as_deref(),
            reference,
            sha256.as_deref(),
            version.as_deref(),
            registry.as_deref(),
        )?;
    }
    eprintln!("Added project dependency");
    Ok(())
}

fn count_and_remove(path: &Path) -> Result<(u64, u64)> {
    fn measure_tree(p: &Path) -> (u64, u64) {
        let Ok(meta) = fs::symlink_metadata(p) else {
            return (0, 0);
        };
        if meta.is_dir() {
            let mut files = 0u64;
            let mut bytes = 0u64;
            if let Ok(entries) = fs::read_dir(p) {
                for entry in entries.flatten() {
                    let (f, b) = measure_tree(&entry.path());
                    files = files.saturating_add(f);
                    bytes = bytes.saturating_add(b);
                }
            }
            (files, bytes)
        } else {
            (1, meta.len())
        }
    }

    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok((0, 0));
    };
    let stats = measure_tree(path);
    if meta.is_dir() {
        fs::remove_dir_all(path).with_context(|| format!("removing {}", path.display()))?;
    } else {
        fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(stats)
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KiB", b / KIB)
    } else if b < GIB {
        format!("{:.2} MiB", b / MIB)
    } else {
        format!("{:.2} GiB", b / GIB)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_clean(
    input: Input,
    project: Option<PathBuf>,
    release: bool,
    configuration: Option<String>,
    target: Option<String>,
    cache_flag: bool,
    all: bool,
    json: bool,
) -> Result<()> {
    ensure!(
        !(input.path.is_some() && project.is_some()),
        "specify either a positional project path or --project, not both"
    );
    let explicit_project = project.or(input.path);
    let profile_filter = if release || configuration.is_some() {
        Some(tools::profile(parse_configuration(
            release,
            configuration.as_deref(),
        )?))
    } else {
        None
    };
    let target_filter = target
        .as_deref()
        .map(target::TargetSpec::parse)
        .transpose()?;

    let clean_cache = cache_flag || all;
    let clean_project = !cache_flag
        || all
        || explicit_project.is_some()
        || profile_filter.is_some()
        || target_filter.is_some();

    let mut project_report = None;
    if clean_project {
        let (name, dir) = Project::locate_for_clean(explicit_project.as_deref())?;
        let mut removed_files = 0u64;
        let mut removed_bytes = 0u64;
        let targets: Vec<PathBuf> = match (target_filter, profile_filter) {
            (None, None) => vec![dir.join("bin"), dir.join("obj")],
            (Some(spec), None) => vec![
                dir.join("bin").join(spec.triple),
                dir.join("obj").join(spec.triple),
            ],
            (None, Some(prof)) => vec![dir.join("bin").join(prof), dir.join("obj").join(prof)],
            (Some(spec), Some(prof)) => vec![
                dir.join("bin").join(spec.triple).join(prof),
                dir.join("obj").join(spec.triple).join(prof),
            ],
        };
        for path in &targets {
            let (f, b) = count_and_remove(path)?;
            removed_files = removed_files.saturating_add(f);
            removed_bytes = removed_bytes.saturating_add(b);
        }
        if let Some(spec) = target_filter {
            let _ = fs::remove_dir(dir.join("bin").join(spec.triple));
            let _ = fs::remove_dir(dir.join("obj").join(spec.triple));
        }
        let _ = fs::remove_dir(dir.join("bin"));
        let _ = fs::remove_dir(dir.join("obj"));
        if !json {
            eprintln!(
                "Cleaned {name} ({removed_files} files, {} removed)",
                format_bytes(removed_bytes)
            );
        }
        project_report = Some((name, dir, removed_files, removed_bytes));
    }

    let mut cache_report = None;
    if clean_cache {
        let stats = cache::clean().context("cleaning build cache")?;
        if !json {
            let where_str = stats
                .path
                .as_ref()
                .map(|p| format!(" {}", p.display()))
                .unwrap_or_default();
            eprintln!(
                "Cleaned build cache{where_str} ({} files, {} removed)",
                stats.removed_files,
                format_bytes(stats.removed_bytes)
            );
        }
        cache_report = Some(stats);
    }

    if json {
        let mut payload = serde_json::json!({ "schema": 1 });
        if let Some((name, dir, files, bytes)) = project_report {
            payload["project"] = serde_json::Value::String(name);
            payload["directory"] = serde_json::Value::String(dir.to_string_lossy().into_owned());
            payload["removed_files"] = serde_json::Value::from(files);
            payload["removed_bytes"] = serde_json::Value::from(bytes);
        }
        if let Some(stats) = cache_report {
            payload["cache"] = serde_json::json!({
                "path": stats.path.map(|p| p.to_string_lossy().into_owned()),
                "removed_files": stats.removed_files,
                "removed_bytes": stats.removed_bytes,
            });
        }
        println!("{payload}");
    }
    Ok(())
}

fn execute() -> Result<ExitCode> {
    let cli = Cli::parse();
    if cli.no_cache {
        cache::disable();
    }
    match cli.command {
        Action::Gpu(options) => return gpu::execute(options),
        Action::New {
            first,
            second,
            output,
            name,
            use_program_main,
            lib,
            list,
        } => {
            run_new(first, second, output, name, use_program_main, lib, list)?;
        }
        Action::Pack {
            input,
            version,
            output,
        } => {
            let mut project = Project::load_for_check(input.path.as_deref())?;
            // A format 1 package cannot describe the manifest's implicit
            // imports. Check the same source environment a consumer sees.
            let implicit = !project.implicit_usings_files.is_empty();
            project.implicit_usings_files.clear();
            let checked = Snapshot::load(&project)?.analyze(sema::Mode::Library);
            if implicit {
                checked.context("checking portable sources for pack. Add explicit using directives for namespaces supplied by ImplicitUsings")?;
            } else {
                checked?;
            }
            packages::pack(&project, &version, output.as_deref())?;
        }
        Action::Restore {
            input,
            locked,
            registry,
        } => {
            let project =
                Project::restore_with_options(input.path.as_deref(), locked, registry.as_deref())?;
            eprintln!("Verified dependencies of {}", project.name);
        }
        Action::Add {
            targets,
            project,
            sha256,
            version,
            registry,
        } => {
            run_add(targets, project, sha256, version, registry)?;
        }
        Action::Symbols(input) => {
            let project = Project::load_for_check(input.path.as_deref())?;
            symbols::print(&project)?;
        }
        Action::Check {
            input,
            target,
            memory_profile,
            no_gc,
            bare_metal,
        } => {
            let parsed_target = target
                .as_deref()
                .map(target::TargetSpec::parse)
                .transpose()?;
            let mut project = Project::load_for_check(input.path.as_deref())?;
            apply_target_profile(
                &mut project,
                parse_memory_profile(memory_profile.as_deref(), no_gc, bare_metal)?,
                parsed_target,
            )?;
            Snapshot::load_for_target(&project, parsed_target)?.check(project.is_library)?;
            eprintln!(
                "Checked {} ({} source files)",
                project.name,
                project.files.len()
            );
        }
        Action::EmitIr {
            input,
            target,
            memory_profile,
            no_gc,
            bare_metal,
        } => {
            let parsed_target = target
                .as_deref()
                .map(target::TargetSpec::parse)
                .transpose()?;
            let mut project = input.load()?;
            apply_target_profile(
                &mut project,
                parse_memory_profile(memory_profile.as_deref(), no_gc, bare_metal)?,
                parsed_target,
            )?;
            print!(
                "{}",
                Snapshot::load_for_target(&project, parsed_target)?
                    .product_for_target(sema::Mode::Application, true, false, parsed_target)?
                    .ir
            );
        }
        Action::EmitHeader(input) => {
            let project = Project::load_for_check(input.path.as_deref())?;
            let program = Snapshot::load(&project)?.analyze(sema::Mode::Validation)?;
            print!("{}", native_abi::header(&program)?);
        }
        Action::Abi { input, name } => {
            let project = Project::load_for_check(input.path.as_deref())?;
            let files = Snapshot::load(&project)?.resolve()?;
            // After binding, classes also have payload layouts. Only allow
            // declared, non-generic value types in the isolated probe.
            ensure!(
                files
                    .iter()
                    .flat_map(|file| &file.structs)
                    .any(|s| s.name == name && s.type_params.is_empty()),
                "error CSXX2011: expected a non-generic struct, found '{name}'"
            );
            let program = check_files(files, sema::Mode::Validation)?;
            let layout = program
                .structs
                .iter()
                .find(|s| s.name == name)
                .context("missing checked struct for ABI probe")?;
            println!("{}", native_abi::layout(layout)?);
        }
        Action::Prove {
            input,
            options,
            target,
            memory_profile,
            no_gc,
            bare_metal,
            json,
        } => {
            cache::disable();
            let parsed_target = target
                .as_deref()
                .map(target::TargetSpec::parse)
                .transpose()?;
            let explicit_profile =
                parse_memory_profile(memory_profile.as_deref(), no_gc, bare_metal)?;
            proof::run_with_profile(
                input.path.as_deref(),
                explicit_profile,
                parsed_target,
                options,
                json,
            )?;
        }
        Action::Fuzz {
            input,
            target,
            runs,
            max_len,
            seed,
            corpus,
            artifacts,
            repro,
            sanitize,
            memory_profile,
            no_gc,
        } => {
            let explicit_profile = parse_memory_profile(memory_profile.as_deref(), no_gc, false)?;
            return fuzz::run(fuzz::FuzzOptions {
                path: input.path,
                target_name: target,
                runs,
                max_len,
                seed,
                corpus,
                artifacts,
                repro,
                sanitize,
                memory_profile: explicit_profile,
            });
        }
        Action::Build {
            build,
            prove,
            mut checks,
            print_path,
            json,
        } => {
            ensure!(
                prove || !checks.requested(),
                "proof options on build require --prove"
            );
            checks.normalize();
            let gate = prove.then_some(&checks);
            let release = build.effective_release(false)?;
            let target_triple = build.effective_target()?.map(|t| t.triple);
            if print_path || json {
                let profile = tools::profile(release);
                let path = std::path::absolute(compile(build, BuildMode::Report, gate)?)?;
                let executable = path
                    .to_str()
                    .context("the executable path cannot be represented as UTF-8")?;
                if json {
                    let mut report = serde_json::json!({
                        "schema": 1,
                        "profile": profile,
                        "executable": executable,
                    });
                    if let Some(triple) = target_triple {
                        report["target"] = serde_json::Value::String(triple.to_owned());
                    }
                    println!("{report}");
                } else {
                    ensure!(
                        !executable.contains(['\n', '\r']),
                        "executable path contains a line break, use --json instead"
                    );
                    println!("{executable}");
                }
            } else {
                let path = compile(build, BuildMode::Application, gate)?;
                eprintln!("Built {}", path.display());
            }
        }
        Action::Publish {
            mut build,
            strip,
            prove,
            mut checks,
            print_path,
            json,
        } => {
            ensure!(
                prove || !checks.requested(),
                "proof options on publish require --prove"
            );
            ensure!(
                !build.emit_obj && !build.emit_csxxlib,
                "`csxx publish` produces a deployable binary and cannot be combined with --emit-obj or --emit-csxxlib"
            );
            checks.normalize();
            let gate = prove.then_some(&checks);
            let release = build.effective_release(true)?;
            let parsed_target = build.effective_target()?;
            let explicit_out = build.output.take();
            let input_path = build.effective_path()?.map(Path::to_path_buf);
            let project_info = Project::load(input_path.as_deref())?;
            let profile = tools::profile(release);
            let publish_dir = explicit_out.unwrap_or_else(|| {
                if let Some(spec) = parsed_target {
                    project_info
                        .directory
                        .join("bin")
                        .join(spec.triple)
                        .join(profile)
                        .join("publish")
                } else {
                    project_info
                        .directory
                        .join("bin")
                        .join(profile)
                        .join("publish")
                }
            });
            let mode = if print_path || json {
                BuildMode::Report
            } else {
                BuildMode::Application
            };
            let built = compile_with_default_profile(build, mode, gate, true)?;
            let can_strip = strip
                && parsed_target.is_none_or(|t| t.is_host())
                && !parsed_target.is_some_and(|t| t.is_wasm());
            let published = stage_output(&built, &publish_dir, release, can_strip)?;
            if print_path || json {
                let published = std::path::absolute(published)?;
                let executable = published
                    .to_str()
                    .context("the published path cannot be represented as UTF-8")?;
                if json {
                    let mut report = serde_json::json!({
                        "schema": 1,
                        "profile": profile,
                        "output": published.parent().context("missing publish directory")?,
                        "executable": executable,
                    });
                    if let Some(spec) = parsed_target {
                        report["target"] = serde_json::Value::String(spec.triple.to_owned());
                    }
                    println!("{report}");
                } else {
                    ensure!(
                        !executable.contains(['\n', '\r']),
                        "executable path contains a line break, use --json instead"
                    );
                    println!("{executable}");
                }
            } else {
                eprintln!("Published {}", published.display());
            }
        }
        Action::Test(build) => {
            let status = Command::new(compile(build, BuildMode::Tests, None)?)
                .status()
                .context("starting tests")?;
            return Ok(ExitCode::from(status.code().unwrap_or(1) as u8));
        }
        Action::Run { build, args } => {
            let parsed_target = build.effective_target()?;
            ensure!(
                !build.emit_obj && !build.emit_csxxlib && parsed_target.is_none_or(|t| t.is_host()),
                "`csxx run` executes on the host and cannot be combined with --emit-obj, --emit-csxxlib, or a non-host --target"
            );
            let status = Command::new(compile(build, BuildMode::Application, None)?)
                .args(args)
                .status()
                .context("starting executable")?;
            return Ok(ExitCode::from(status.code().unwrap_or(1) as u8));
        }
        Action::Watch {
            first,
            second,
            project,
            release,
            configuration,
            poll_ms,
            max_runs,
            args,
        } => {
            let (kind, pos_path) = match first.as_deref().and_then(watch::WatchKind::parse) {
                Some(kind) => (kind, second),
                None => {
                    ensure!(
                        second.is_none(),
                        "unknown watch action '{}' (supported: run, test, check, build)",
                        first.as_deref().unwrap_or_default()
                    );
                    (watch::WatchKind::Run, first.map(PathBuf::from))
                }
            };
            ensure!(
                !(pos_path.is_some() && project.is_some()),
                "specify either a positional project path or --project, not both"
            );
            let effective_release = parse_configuration(release, configuration.as_deref())?;
            return watch::run(watch::WatchOptions {
                kind,
                path: project.or(pos_path),
                release: effective_release,
                args,
                poll_ms,
                max_runs,
            });
        }
        Action::Fmt { input, check } => {
            tools::format(&Project::load_for_check(input.path.as_deref())?, check)?
        }
        Action::Clean {
            input,
            project,
            release,
            configuration,
            target,
            cache,
            all,
            json,
        } => {
            run_clean(
                input,
                project,
                release,
                configuration,
                target,
                cache,
                all,
                json,
            )?;
        }
        Action::Doctor { json } => return Ok(tools::doctor(json)),
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    execute().unwrap_or_else(|error| {
        eprintln!("csxx: {error:#}");
        ExitCode::FAILURE
    })
}
