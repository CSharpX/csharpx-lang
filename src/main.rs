mod ast;
mod generics;
mod hir;
mod llvm;
mod parser;
mod project;
mod sema;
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
    /// Add a local library reference to a project.
    Add {
        /// Path to the library's .csxxproj file.
        reference: PathBuf,
        /// Project directory or manifest to edit (default: current directory).
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// Parse and type-check without invoking LLVM.
    Check(Input),
    /// Print unoptimized LLVM IR to stdout.
    EmitIr(Input),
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
    Doctor,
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

fn analyze(project: &Project, mode: sema::Mode) -> Result<hir::Program> {
    let mut files = project
        .files
        .iter()
        .map(|path| {
            let source =
                fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
            let file = parser::parse(path, &source)?;
            if !project.own_files.contains(path)
                && (!file.top_level.is_empty()
                    || file
                        .classes
                        .iter()
                        .any(|c| c.methods.iter().any(|m| m.name == "Main")))
            {
                anyhow::bail!(
                    "{}: error CSXX2012: referenced libraries cannot define an entry point",
                    file.loc
                );
            }
            Ok(file)
        })
        .collect::<Result<Vec<_>>>()?;
    generics::expand(&mut files)?;
    sema::check(files, mode)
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
    let ir = llvm::emit(
        &analyze(&project, mode)?,
        !options.release && !cfg!(windows),
    );
    let path = tools::build(&project, &ir, options.release)?;
    eprintln!("Built {}", path.display());
    Ok(path)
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
        Action::Add { reference, project } => {
            Project::add_reference(project.as_deref(), &reference)?;
            eprintln!("Added reference to {}", reference.display());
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
        Action::Build(options) => {
            compile(options, false)?;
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
        Action::Doctor => tools::doctor()?,
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    execute().unwrap_or_else(|error| {
        eprintln!("csxx: {error:#}");
        ExitCode::FAILURE
    })
}
