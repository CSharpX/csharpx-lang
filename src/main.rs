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
    Restore(Input),
    /// Add a local library or an immutable source package.
    Add {
        /// A .csxxproj file, .csxxpkg file or HTTPS package URL.
        reference: String,
        /// Expected SHA-256, required for HTTPS.
        #[arg(long)]
        sha256: Option<String>,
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
    EmitIr(Input),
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
    let native = tools::BuildOptions {
        release: options.release,
        reserve_stdout: matches!(mode, BuildMode::Report),
    };
    let tests = matches!(mode, BuildMode::Tests);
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
            return proof::build_elf(&snapshot, &project, checks, options.release);
        }
        proof::gate(&snapshot, mode, options.release, native_sources, checks)?
    } else {
        snapshot.product(mode, options.release, native_sources)?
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
        Action::Restore(input) => {
            let project = Project::restore(input.path.as_deref())?;
            eprintln!("Verified dependencies of {}", project.name);
        }
        Action::Add {
            reference,
            project,
            sha256,
        } => {
            if reference.ends_with(".csxxproj") && !reference.contains("://") {
                anyhow::ensure!(sha256.is_none(), "--sha256 applies to packages only");
                Project::add_reference(project.as_deref(), std::path::Path::new(&reference))?;
            } else {
                Project::add_package(project.as_deref(), &reference, sha256.as_deref())?;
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
        Action::EmitIr(input) => {
            let project = input.load()?;
            print!(
                "{}",
                Snapshot::load(&project)?
                    .product(sema::Mode::Application, true, false)?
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
                let path = compile(build, BuildMode::Report, gate)?;
                let executable = path
                    .to_str()
                    .context("the executable path cannot be represented as UTF-8")?;
                if json {
                    let report = serde_json::json!({
                        "schema": 1,
                        "profile": profile,
                        "executable": executable,
                    });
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
