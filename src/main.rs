mod ast;
mod cache;
mod frontend;
mod functional;
mod generics;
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

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use frontend::Snapshot;
use project::Project;
use std::{
    path::PathBuf,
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
    /// Create a CSharpX console project or a source library.
    New {
        directory: PathBuf,
        /// Generate a library with a sample test.
        #[arg(long)]
        lib: bool,
    },
    /// Pack an independent library as a portable source archive.
    Pack {
        #[command(flatten)]
        input: Input,
        /// Exact package version (e.g. 1.0.0).
        #[arg(long)]
        version: String,
        /// Output directory (default: bin/packages in the library).
        #[arg(long)]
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
        #[arg(long)]
        registry: Option<String>,
    },
    /// Add a local library or an immutable source package.
    Add {
        /// A .csxxproj file, .csxxpkg file, HTTPS package URL or registry package ID.
        reference: String,
        /// Expected SHA-256, required for direct HTTPS package URLs.
        #[arg(long)]
        sha256: Option<String>,
        /// Semantic version or range when adding a package.
        #[arg(long)]
        version: Option<String>,
        /// Package registry index path or HTTPS URL.
        #[arg(long)]
        registry: Option<String>,
        /// Project directory or manifest to edit (default: current directory).
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Parse and type-check without invoking LLVM.
    Check(Input),
    /// Prove all annotated scalar methods in a source file or project.
    Prove {
        #[command(flatten)]
        input: Input,
        #[command(flatten)]
        options: proof::Options,
        /// Print a machine-readable success or failure report.
        #[arg(long)]
        json: bool,
    },
    /// Print source declarations and locations as JSON for editor tools.
    Symbols(Input),
    /// Print unoptimized LLVM IR to stdout.
    EmitIr {
        #[command(flatten)]
        input: Input,
        /// Target architecture triple or alias (e.g. aarch64-unknown-linux-gnu, wasm32-unknown-unknown).
        #[arg(long)]
        target: Option<String>,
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
    /// Build a native executable for the host. Use --print-path to locate it.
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
    /// Format CSharpX files using clang-format in C# mode.
    Fmt {
        #[command(flatten)]
        input: Input,
        /// Fail on formatting differences without modifying files.
        #[arg(long)]
        check: bool,
    },
    /// Show tool versions and test native compilation.
    Doctor {
        /// Write a structured toolchain report to stdout.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
struct Input {
    /// A .csxx file, .csxxproj, or project directory (default: current).
    path: Option<PathBuf>,
}

#[derive(Args)]
struct BuildArgs {
    #[command(flatten)]
    input: Input,
    /// Enable LLVM optimizations (-O2).
    #[arg(long)]
    release: bool,
    /// Cross-compile for a target architecture triple or alias (e.g. aarch64-unknown-linux-gnu, wasm32-unknown-unknown).
    #[arg(long)]
    target: Option<String>,
    /// Emit a relocatable target object file (.o/.obj) without running the target OS linker.
    #[arg(long)]
    emit_obj: bool,
}

impl Input {
    fn load(&self) -> Result<Project> {
        Project::load(self.path.as_deref())
    }
}

fn check_files(mut files: Vec<ast::File>, mode: sema::Mode) -> Result<hir::Program> {
    cache::measured("lower", || functional::lower(&mut files))?;
    let mut program = generics::check(files, mode)?;
    cache::measured("optimize", || frontend::optimize(&mut program));
    Ok(program)
}

enum BuildMode {
    Application,
    Tests,
    Report,
}

fn compile(options: BuildArgs, mode: BuildMode, proof: Option<&proof::Options>) -> Result<PathBuf> {
    if proof.is_some() {
        cache::disable();
    }
    let parsed_target = options
        .target
        .as_deref()
        .map(target::TargetSpec::parse)
        .transpose()?;
    let native = tools::BuildOptions {
        release: options.release,
        reserve_stdout: matches!(mode, BuildMode::Report),
        target: parsed_target,
        emit_obj: options.emit_obj,
    };
    let tests = matches!(mode, BuildMode::Tests);
    if tests {
        anyhow::ensure!(
            !options.emit_obj && parsed_target.is_none_or(|t| t.is_host()),
            "`csxx test` executes on the host and cannot be combined with --emit-obj or a non-host --target"
        );
    }
    let mut project = if tests {
        Project::load_for_check(options.input.path.as_deref())?
    } else {
        options.input.load()?
    };
    let mode = if tests {
        project.name.push_str(".tests");
        sema::Mode::Tests(&project.own_files)
    } else {
        sema::Mode::Application
    };
    let snapshot = Snapshot::load(&project)?;
    let native_sources = !project.native_sources.is_empty();
    let product = if let Some(checks) = proof {
        if checks.elf {
            anyhow::ensure!(
                !options.emit_obj
                    && parsed_target.is_none_or(|t| t.triple == "x86_64-unknown-linux-gnu"),
                "--prove --elf produces a freestanding Linux x86_64 ELF only"
            );
            return proof::build_elf(&snapshot, &project, checks, options.release);
        }
        proof::gate(
            &snapshot,
            mode,
            options.release,
            native_sources,
            checks,
            parsed_target,
        )?
    } else {
        snapshot.product_for_target(mode, options.release, native_sources, parsed_target)?
    };
    tools::build(
        &project,
        &product.ir,
        native,
        product.features,
        product.header.as_deref(),
    )
}

fn execute() -> Result<ExitCode> {
    let cli = Cli::parse();
    if cli.no_cache {
        cache::disable();
    }
    match cli.command {
        Action::New { directory, lib } => {
            if lib {
                Project::create_library(&directory)?;
            } else {
                Project::create(&directory)?;
            }
            eprintln!("Created {}", directory.display());
        }
        Action::Pack {
            input,
            version,
            output,
        } => {
            let project = Project::load_for_check(input.path.as_deref())?;
            Snapshot::load(&project)?.analyze(sema::Mode::Library)?;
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
            reference,
            project,
            sha256,
            version,
            registry,
        } => {
            if reference.ends_with(".csxxproj") && !reference.contains("://") {
                anyhow::ensure!(
                    sha256.is_none() && version.is_none() && registry.is_none(),
                    "--sha256, --version, and --registry apply to packages only"
                );
                Project::add_reference(project.as_deref(), std::path::Path::new(&reference))?;
            } else {
                Project::add_package_with_options(
                    project.as_deref(),
                    &reference,
                    sha256.as_deref(),
                    version.as_deref(),
                    registry.as_deref(),
                )?;
            }
            eprintln!("Added project dependency");
        }
        Action::Symbols(input) => {
            let project = Project::load_for_check(input.path.as_deref())?;
            symbols::print(&project)?;
        }
        Action::Check(input) => {
            let project = Project::load_for_check(input.path.as_deref())?;
            Snapshot::load(&project)?.check(project.is_library)?;
            eprintln!(
                "Checked {} ({} source files)",
                project.name,
                project.files.len()
            );
        }
        Action::EmitIr { input, target } => {
            let parsed_target = target
                .as_deref()
                .map(target::TargetSpec::parse)
                .transpose()?;
            let project = input.load()?;
            print!(
                "{}",
                Snapshot::load(&project)?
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
            anyhow::ensure!(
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
            json,
        } => {
            cache::disable();
            proof::run(input.path.as_deref(), options, json)?;
        }
        Action::Build {
            build,
            prove,
            mut checks,
            print_path,
            json,
        } => {
            anyhow::ensure!(
                prove || !checks.requested(),
                "proof options on build require --prove"
            );
            checks.normalize();
            let gate = prove.then_some(&checks);
            if print_path || json {
                let profile = tools::profile(build.release);
                let target_triple = build
                    .target
                    .as_deref()
                    .map(target::TargetSpec::parse)
                    .transpose()?
                    .map(|t| t.triple);
                let path = compile(build, BuildMode::Report, gate)?;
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
                    anyhow::ensure!(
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
        Action::Test(build) => {
            let status = Command::new(compile(build, BuildMode::Tests, None)?)
                .status()
                .context("starting tests")?;
            return Ok(ExitCode::from(status.code().unwrap_or(1) as u8));
        }
        Action::Run { build, args } => {
            let parsed_target = build
                .target
                .as_deref()
                .map(target::TargetSpec::parse)
                .transpose()?;
            anyhow::ensure!(
                !build.emit_obj && parsed_target.is_none_or(|t| t.is_host()),
                "`csxx run` executes on the host and cannot be combined with --emit-obj or a non-host --target"
            );
            let status = Command::new(compile(build, BuildMode::Application, None)?)
                .args(args)
                .status()
                .context("starting executable")?;
            return Ok(ExitCode::from(status.code().unwrap_or(1) as u8));
        }
        Action::Fmt { input, check } => {
            tools::format(&Project::load_for_check(input.path.as_deref())?, check)?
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
