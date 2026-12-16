mod ast;
mod functional;
mod generics;
mod hir;
mod llvm;
mod namespaces;
mod native_abi;
mod packages;
mod parser;
mod project;
mod sema;
mod split_views;
mod stdlib;
mod symbols;
mod tools;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use project::Project;
use std::{
    fs,
    path::PathBuf,
    process::{Command, ExitCode},
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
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
    /// Build a native executable for the host.
    Build(Build),
    /// Run public static bool TestName() methods in a separate executable.
    Test(Build),
    /// Build, then run the native executable.
    Run {
        #[command(flatten)]
        build: Build,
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
struct Build {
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

fn resolve(project: &Project) -> Result<Vec<ast::File>> {
    let mut files = Vec::new();
    for path in &project.files {
        let source =
            fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        for file in parser::parse_units(path, &source)? {
            if !project.own_files.contains(path)
                && (!file.top_level.is_empty()
                    || file.classes.iter().any(|c| {
                        c.type_params.is_empty() && c.methods.iter().any(ast::Method::entry_point)
                    }))
            {
                anyhow::bail!(
                    "{}: error CSXX2012: referenced libraries cannot define an entry point",
                    file.loc
                );
            }
            files.push(file);
        }
    }
    namespaces::resolve(&mut files)?;
    Ok(files)
}

fn analyze(project: &Project, mode: sema::Mode) -> Result<hir::Program> {
    check_files(resolve(project)?, mode)
}

fn check_files(mut files: Vec<ast::File>, mode: sema::Mode) -> Result<hir::Program> {
    functional::lower(&mut files)?;
    let mut program = generics::check(files, mode)?;
    if std::env::var_os("CSXX_SPLIT_VIEWS").is_none_or(|v| v != "0") {
        split_views::optimize(&mut program);
    }
    if std::env::var_os("CSXX_LINQ_FUSION").is_none_or(|v| v != "0") {
        sema::linq::optimize(&mut program);
    }
    Ok(program)
}

fn compile(options: Build, tests: bool) -> Result<PathBuf> {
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
    let program = analyze(&project, mode)?;
    let used = |name: &str| program.structs.iter().any(|s| s.name == name);
    let features = tools::Runtime {
        sqlite: used(stdlib::SQLITE_HANDLE),
        streams: used(stdlib::STREAM_HANDLE),
        listener: used(stdlib::LISTENER),
        http: used(stdlib::HTTP_CLIENT),
        json: used(stdlib::JSON_ELEMENT),
        tasks: program.tasks,
        queue: program.structs.iter().any(|s| stdlib::is_queue(&s.name)),
        channels: program.structs.iter().any(|s| stdlib::is_channel(&s.name)),
    };
    let ir = llvm::emit(&program, !options.release && !cfg!(windows));
    let header = if project.native_sources.is_empty() {
        None
    } else {
        Some(native_abi::header(&program)?)
    };
    tools::build(&project, &ir, options.release, features, header.as_deref())
}

fn execute() -> Result<ExitCode> {
    match Cli::parse().command {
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
            analyze(&project, sema::Mode::Library)?;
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
            analyze(
                &project,
                if project.is_library {
                    sema::Mode::Library
                } else {
                    sema::Mode::Application
                },
            )?;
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
                llvm::emit(&analyze(&project, sema::Mode::Application)?, false)
            );
        }
        Action::EmitHeader(input) => {
            let project = Project::load_for_check(input.path.as_deref())?;
            let program = analyze(&project, sema::Mode::Validation)?;
            print!("{}", native_abi::header(&program)?);
        }
        Action::Abi { input, name } => {
            let project = Project::load_for_check(input.path.as_deref())?;
            let files = resolve(&project)?;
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
        Action::Build(options) => {
            let path = compile(options, false)?;
            eprintln!("Built {}", path.display());
        }
        Action::Test(build) => {
            let status = Command::new(compile(build, true)?)
                .status()
                .context("starting tests")?;
            return Ok(ExitCode::from(status.code().unwrap_or(1) as u8));
        }
        Action::Run { build, args } => {
            let status = Command::new(compile(build, false)?)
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
