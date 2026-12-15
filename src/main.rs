mod ast;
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
    /// Create a CSharpX console project.
    New { directory: PathBuf },
    /// Parse and type-check without invoking LLVM.
    Check(Input),
    /// Print unoptimized LLVM IR to stdout.
    EmitIr(Input),
    /// Build a native executable for the host.
    Build(Build),
    /// Build, then run the native executable.
    Run(Build),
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

fn analyze(project: &Project) -> Result<hir::Program> {
    let files = project
        .files
        .iter()
        .map(|path| {
            let source =
                fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
            parser::parse(path, &source)
        })
        .collect::<Result<Vec<_>>>()?;
    sema::check(files)
}

fn compile(options: Build) -> Result<PathBuf> {
    let project = options.input.load()?;
    let ir = llvm::emit(&analyze(&project)?);
    let path = tools::build(&project, &ir, options.release)?;
    eprintln!("Built {}", path.display());
    Ok(path)
}

fn execute() -> Result<ExitCode> {
    match Cli::parse().command {
        Action::New { directory } => {
            Project::create(&directory)?;
            eprintln!("Created {}", directory.display());
        }
        Action::Check(input) => {
            let project = input.load()?;
            analyze(&project)?;
            eprintln!(
                "Checked {} ({} source files)",
                project.name,
                project.files.len()
            );
        }
        Action::EmitIr(input) => {
            let project = input.load()?;
            print!("{}", llvm::emit(&analyze(&project)?));
        }
        Action::Build(options) => {
            compile(options)?;
        }
        Action::Run(options) => {
            let status = Command::new(compile(options)?)
                .status()
                .context("starting executable")?;
            return Ok(ExitCode::from(status.code().unwrap_or(1) as u8));
        }
        Action::Fmt { input, check } => tools::format(&input.load()?, check)?,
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
