//! Contract verification is opt-in. A gated build consumes the very same
//! checked program as the verifier, without reloading sources or cached IR.
mod engine;
mod lean;
mod logic;
mod numeric;
mod solver;
mod translation;

use crate::{
    frontend::{self, Snapshot},
    hir::Program,
    llvm,
    project::Project,
    sema,
};
use anyhow::{Context, Result, bail, ensure};
use logic::{Graph, Op, Sort, Term};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

const DEFAULT_TIMEOUT: u64 = 15000;
#[derive(clap::Args)]
pub struct Options {
    /// Require an annotated parameterless Main with a postcondition and no assumptions.
    #[arg(long)]
    entry: bool,
    /// Write replayable queries, Lean theorems and a report to a new directory.
    #[arg(long, value_name = "DIR")]
    emit: Option<PathBuf>,
    /// Require Lean 4.24.0 to check every generated theorem.
    #[arg(long)]
    lean: bool,
    /// Check acyclic scalar LLVM bodies (use --release when building).
    #[arg(long)]
    llvm: bool,
    /// Prove integer arithmetic and casts do not wrap even outside checked.
    #[arg(long)]
    deny_overflow: bool,
    /// Deadline per Z3 query and for the combined Lean check, in milliseconds.
    #[arg(long,default_value_t=DEFAULT_TIMEOUT,value_parser=clap::value_parser!(u64).range(1..=300000))]
    timeout_ms: u64,
}

impl Options {
    pub fn requested(&self) -> bool {
        self.emit.is_some()
            || self.lean
            || self.llvm
            || self.entry
            || self.deny_overflow
            || self.timeout_ms != DEFAULT_TIMEOUT
    }
}

pub fn gate(
    snapshot: &Snapshot<'_>,
    mode: sema::Mode,
    release: bool,
    native: bool,
    options: &Options,
) -> Result<frontend::Product> {
    ensure!(
        !options.llvm || release,
        "error CSXX4001: --llvm requires --release for a non-debug build"
    );
    let (program, targets) = prepare(snapshot, mode)?;
    // Feed exactly the IR that passed translation checking to the native build.
    // No second lowering, source read or cache lookup between the two.
    let product = frontend::lower_product(&program, release, native)?;
    let ir = options.llvm.then_some(product.ir.as_str());
    verify(snapshot, &program, &targets, options, ir)?;
    Ok(product)
}

pub fn run(path: Option<&Path>, options: Options, json: bool) -> Result<()> {
    let run = || {
        let project = Project::load_for_check(path)?;
        let snapshot = Snapshot::load(&project)?;
        let (program, targets) = prepare(&snapshot, sema::Mode::Validation)?;
        let ir = options.llvm.then(|| llvm::emit_functions(&program));
        verify(&snapshot, &program, &targets, &options, ir.as_deref())
    };
    match run() {
        Ok(report) => {
            if json {
                println!("{report}");
            } else {
                for m in report["methods"].as_array().unwrap() {
                    println!(
                        "Verified {} ({} obligations)",
                        m["name"].as_str().unwrap(),
                        m["count"]
                    );
                }
                println!(
                    "Verified annotated methods only. Z3 passed. Lean {}. LLVM translation {}.",
                    if options.lean { "passed" } else { "unchecked" },
                    if options.llvm { "passed" } else { "unchecked" }
                );
            }
            Ok(())
        }
        Err(err) => {
            if json {
                println!(
                    "{}",
                    json!({"schema":1,"verified":false,"error":format!("{err:#}")})
                );
            }
            Err(err)
        }
    }
}

fn sha(bytes: &str) -> String {
    format!("{:x}", Sha256::digest(bytes.as_bytes()))
}

fn prepare(snapshot: &Snapshot<'_>, mode: sema::Mode) -> Result<(Program, Vec<engine::Target>)> {
    let files = snapshot.resolve()?;
    let targets = engine::targets(&files).context("error CSXX4001: unsupported proof input")?;
    let program = crate::check_files(files, mode)?;
    Ok((program, targets))
}

fn verify(
    snapshot: &Snapshot<'_>,
    program: &Program,
    targets: &[engine::Target],
    opts: &Options,
    ir: Option<&str>,
) -> Result<Value> {
    let plan =
        engine::Plan::bind(program, targets).context("error CSXX4001: unresolved contract")?;
    let entry = plan.entry_covered(program);
    ensure!(
        !opts.entry || entry,
        "error CSXX4001: --entry requires a parameterless annotated Main with Ensures and no Requires"
    );
    let version = solver::version(opts.timeout_ms)
        .context("error CSXX4004: Z3 is required for proof checking")?;
    let mut methods = vec![];
    let mut evidence = Evidence::new();
    for (i, t) in targets.iter().enumerate() {
        let engine = plan
            .verify(program, i, t, opts.deny_overflow, ir)
            .with_context(|| format!("{}: error CSXX4001: cannot prove {}", t.loc, t.name))?;
        let first = evidence.entries.len();
        for obligation in &engine.goals {
            evidence
                .discharge(&engine.g, obligation, &t.name, opts)
                .with_context(|| {
                    format!(
                        "{}:{}: {}: {}",
                        t.loc.file.display(),
                        obligation.line,
                        t.name,
                        obligation.label
                    )
                })?;
        }
        methods.push(json!({"name":t.name,"file":t.loc.file.file_name().unwrap_or_default().to_string_lossy(),"line":t.loc.line,"column":t.loc.column,"first":first,"count":evidence.entries.len()-first}));
    }
    if opts.lean {
        lean::check(&evidence.lean, opts.timeout_ms, evidence.entries.len())
            .context("error CSXX4004: Lean replay failed")?;
    }
    let sources:Vec<_>=snapshot.sources.iter().map(|s|json!({"file":s.path.file_name().unwrap_or_default().to_string_lossy(),"sha256":sha(&s.text)})).collect();
    let report = json!({
        "schema":1,"compiler":env!("CARGO_PKG_VERSION"),"verified":true,
        "scope":"annotated scalar methods under declared preconditions",
        "entry":entry,"z3":version,"lean":opts.lean,"llvm":opts.llvm,"deny_overflow":opts.deny_overflow,
        "sources":sources,"llvm_functions_sha256":ir.map(sha),
        "lean_sha256":sha(&evidence.lean),"methods":methods,"obligations":evidence.entries,
    });
    if let Some(dir) = &opts.emit {
        // Never replay from an output directory or silently reuse old evidence.
        fs::create_dir(dir)
            .with_context(|| format!("expected a new evidence directory at {}", dir.display()))?;
        for (i, query) in evidence.scripts.iter().enumerate() {
            fs::write(dir.join(format!("{i:04}.smt2")), query)?;
        }
        fs::write(dir.join("Proof.lean"), evidence.lean)?;
        if let Some(ir) = ir {
            fs::write(dir.join("functions.ll"), ir)?;
        }
        fs::write(
            dir.join("report.json"),
            serde_json::to_string_pretty(&report)?,
        )?;
    }
    Ok(report)
}

struct Evidence {
    entries: Vec<Value>,
    scripts: Vec<String>,
    lean: String,
}

impl Evidence {
    fn new() -> Self {
        Self {
            entries: vec![],
            scripts: vec![],
            lean: lean::HEADER.to_string(),
        }
    }
    fn discharge(
        &mut self,
        g: &Graph,
        o: &engine::Obligation,
        method: &str,
        opts: &Options,
    ) -> Result<()> {
        let index = self.entries.len();
        let (script, inputs) = g.script(o.goal, o.exists);
        let vars: Vec<_> = inputs.iter().map(|t| format!("v{}", t.0)).collect();
        let answer = solver::solve(&script, &vars, opts.timeout_ms)
            .context("error CSXX4004: Z3 query failed")?;
        let witness = match answer {
            solver::Answer::Unsat if o.exists => {
                bail!("error CSXX4002: unsatisfiable preconditions")
            }
            solver::Answer::Unsat => None,
            solver::Answer::Sat(values) => {
                let (nums, explanation) =
                    model(g, &inputs, &values).context("error CSXX4004: invalid solver witness")?;
                ensure!(o.exists, "error CSXX4003: counterexample {explanation}");
                Some(nums)
            }
        };
        self.lean.push_str(
            &lean::theorem(g, o.goal, index, witness.as_deref())
                .context("error CSXX4004: Lean export failed")?,
        );
        let query = solver::script_for_check(&script);
        let variables: Vec<_> = inputs
            .iter()
            .zip(&vars)
            .map(|(t, v)| {
                let Op::Input(label) = &g.nodes[t.0].op else {
                    unreachable!()
                };
                let ty = match g.sort(*t) {
                    Sort::Bool => "bool".to_owned(),
                    Sort::Bits(w, s) => format!("{}{w}", if s { "i" } else { "u" }),
                };
                json!({"symbol":v,"name":label,"type":ty})
            })
            .collect();
        self.entries.push(json!({"method":method,"variables":variables,"line":o.line,"claim":o.label,
            "query":format!("{index:04}.smt2"),"sha256":sha(&query),"theorem":format!("csxx_{index}"),
            "expected":if o.exists{"sat"}else{"unsat"},
        }));
        if opts.emit.is_some() {
            self.scripts.push(query);
        }
        Ok(())
    }
}

fn model(g: &Graph, inputs: &[Term], values: &[String]) -> Result<(Vec<u64>, String)> {
    ensure!(inputs.len() == values.len(), "incomplete model");
    let mut nums = vec![];
    let mut explanation = vec![];
    for (&t, value) in inputs.iter().zip(values) {
        let Op::Input(name) = &g.nodes[t.0].op else {
            bail!("invalid input")
        };
        let (num, display) = match g.sort(t) {
            Sort::Bool => {
                let n = value.parse::<bool>()?;
                (n as u64, n.to_string())
            }
            Sort::Bits(width, signed) => {
                let (n, w) = solver::bits(value).context("expected bit-vector")?;
                ensure!(w == width, "wrong width");
                let shift = 64 - w;
                let display = if signed {
                    (((n << shift) as i64) >> shift).to_string()
                } else {
                    n.to_string()
                };
                (n, display)
            }
        };
        nums.push(num);
        explanation.push(format!("{name}={display}"));
    }
    Ok((
        nums,
        if explanation.is_empty() {
            "(independent of inputs)".into()
        } else {
            explanation.join(", ")
        },
    ))
}
