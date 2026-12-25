//! Contract verification is opt-in. A gated build consumes the very same
//! checked program as the verifier, without reloading sources or cached IR.
mod elf;
mod engine;
mod lean;
mod logic;
mod numeric;
mod solver;
mod translation;
mod whole;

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
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const DEFAULT_TIMEOUT: u64 = 15000;
#[derive(clap::Args)]
pub struct Options {
    /// Cover every declared scalar method, verify the entry and replay typed HIR independently.
    #[arg(long)]
    whole: bool,
    /// Also check complete Linux x86-64 exit-only ELF bytes. Implies --whole.
    #[arg(long)]
    pub elf: bool,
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
    pub fn normalize(&mut self) {
        self.whole |= self.elf;
        self.entry |= self.whole;
        self.lean |= self.whole;
        self.llvm |= self.whole;
    }
    pub fn requested(&self) -> bool {
        self.whole
            || self.elf
            || self.emit.is_some()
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
    target: Option<crate::target::TargetSpec>,
) -> Result<frontend::Product> {
    ensure!(
        !options.llvm || release,
        "error CSXX4001: --llvm requires --release for a non-debug build"
    );
    let (program, targets, invariants) = prepare(snapshot, mode, options, native)?;
    // Feed exactly the IR that passed translation checking to the native build.
    // No second lowering, source read or cache lookup between the two.
    let product = frontend::lower_product_for_target(&program, release, native, target)?;
    let ir = options.llvm.then_some(product.ir.as_str());
    verify(snapshot, &program, &targets, &invariants, options, ir)?;
    Ok(product)
}

pub fn build_elf(
    snapshot: &Snapshot<'_>,
    project: &Project,
    options: &Options,
    release: bool,
) -> Result<PathBuf> {
    ensure!(release, "error CSXX4001: --elf requires --release");
    let (program, targets, invariants) = prepare(
        snapshot,
        sema::Mode::Application,
        options,
        !project.native_sources.is_empty(),
    )?;
    let ir = elf::ir(&program)?;
    let verified = verify(
        snapshot,
        &program,
        &targets,
        &invariants,
        options,
        Some(&ir),
    )?;
    elf::install(
        project,
        verified.image.as_deref().context("missing verified ELF")?,
    )
}

pub fn run_with_profile(
    path: Option<&Path>,
    explicit_profile: Option<crate::ast::MemoryProfile>,
    target: Option<crate::target::TargetSpec>,
    mut options: Options,
    json: bool,
) -> Result<()> {
    options.normalize();
    let run = || {
        let mut project = Project::load_for_check(path)?;
        crate::apply_target_profile(&mut project, explicit_profile, target)?;
        let snapshot = Snapshot::load_for_target(&project, target)?;
        let (program, targets, invariants) = prepare(
            &snapshot,
            sema::Mode::Validation,
            &options,
            !project.native_sources.is_empty(),
        )?;
        let ir = if options.elf {
            Some(elf::ir(&program)?)
        } else {
            options.llvm.then(|| llvm::emit_functions(&program))
        };
        verify(
            &snapshot,
            &program,
            &targets,
            &invariants,
            &options,
            ir.as_deref(),
        )
    };
    match run() {
        Ok(Verified { report, .. }) => {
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
                let scope = if options.elf {
                    "Closed entry, all declared methods and modeled Linux x86-64 ELF"
                } else if options.whole {
                    "Closed entry and all declared methods"
                } else {
                    "Annotated methods only"
                };
                println!(
                    "{scope}. Z3 passed. Lean {}. LLVM translation {}.",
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

fn prepare(
    snapshot: &Snapshot<'_>,
    mode: sema::Mode,
    opts: &Options,
    native: bool,
) -> Result<(Program, Vec<engine::Target>, Vec<engine::StructInvariant>)> {
    let files = snapshot.resolve()?;
    ensure!(
        !opts.whole || !native,
        "error CSXX4001: native sources are outside whole-program verification"
    );
    let declarations = if opts.whole {
        Some(
            whole::check_declarations(&files)
                .context("error CSXX4001: unsupported whole-program declaration")?,
        )
    } else {
        None
    };
    let (targets, invariants) = engine::targets_and_invariants(&files)
        .context("error CSXX4001: unsupported proof input")?;
    let program = crate::check_files_with_profile(files, mode, snapshot.memory_profile)?;
    if let Some(declarations) = declarations {
        let ids = declarations
            .iter()
            .map(|(name, loc)| engine::resolve(&program, name, loc))
            .collect::<Result<BTreeSet<_>>>()
            .context("error CSXX4001: missing or ambiguous whole-program method")?;
        ensure!(
            ids.len() == declarations.len()
                && ids.len() == program.functions.len()
                && program.entry.is_some()
                && !program.tasks,
            "error CSXX4001: whole-program checking requires an explicit Main and a one-to-one method mapping"
        );
    }
    Ok((program, targets, invariants))
}

struct Verified {
    report: Value,
    image: Option<Vec<u8>>,
}

fn verify(
    snapshot: &Snapshot<'_>,
    program: &Program,
    targets: &[engine::Target],
    invariants: &[engine::StructInvariant],
    opts: &Options,
    ir: Option<&str>,
) -> Result<Verified> {
    let plan = engine::Plan::bind(program, targets, invariants)
        .context("error CSXX4001: unresolved contract")?;
    let entry = plan.entry_covered(program);
    ensure!(
        !opts.entry || entry,
        "error CSXX4001: --entry requires a parameterless annotated Main with Ensures and no Requires"
    );
    let version = solver::version(opts.timeout_ms)
        .context("error CSXX4004: Z3 is required for proof checking")?;
    let mut methods = vec![];
    let mut covered = BTreeSet::new();
    let mut entry_bits = None;
    let source_id = |file: &Path| snapshot.sources.iter().position(|s| s.path == file);
    let mut evidence = Evidence::new();
    for (i, t) in targets.iter().enumerate() {
        let (mut engine, entry_value) = plan
            .verify(program, i, t, opts.deny_overflow, ir)
            .with_context(|| format!("{}: error CSXX4001: cannot prove {}", t.loc, t.name))?;
        let first = evidence.entries.len();
        if let Some(value) = entry_value.filter(|_| opts.whole) {
            let bits = closed_result(&mut engine.g, value, opts.timeout_ms)
                .context("error CSXX4004: cannot determine closed entry result")?;
            let constant = engine.g.lit(Sort::Bits(32, true), u64::from(bits));
            engine.goals.push(engine::Obligation {
                label: format!("exact Main result bits {bits}"),
                goal: engine.g.eq(value, constant),
                exists: false,
                line: t.loc.line,
            });
            entry_bits = Some(bits);
        }
        for obligation in &engine.goals {
            evidence
                .discharge(&engine.g, obligation, &t.name, opts, false)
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
        for (&id, &path) in &engine.paths {
            if !opts.whole || covered.contains(&id) {
                covered.insert(id);
                continue;
            }
            let (name, loc) = program.functions[id]
                .source
                .as_ref()
                .context("unnamed method")?;
            // A method may be dead in one root and reachable in another.
            // Require a checked witness from at least one admissible root.
            let witness = engine::Obligation {
                label: format!("reachable method {name} (id {id})"),
                goal: path,
                exists: true,
                line: loc.line,
            };
            if evidence.discharge(&engine.g, &witness, &t.name, opts, true)? {
                covered.insert(id);
            }
        }
        methods.push(json!({
            "name": t.name, "source_id": source_id(&t.loc.file),
            "file": t.loc.file.file_name().unwrap_or_default().to_string_lossy(),
            "line": t.loc.line, "column": t.loc.column,
            "first": first, "count": evidence.entries.len()-first
        }));
    }
    let mut coverage = Vec::new();
    for (id, f) in program.functions.iter().enumerate() {
        let name = f.source.as_ref().map_or("<generated>", |x| x.0.as_str());
        let visited = covered.contains(&id);
        ensure!(
            !opts.whole || visited,
            "error CSXX4001: uncovered method {name}, add a contract or call it on a feasible path from a verified method"
        );
        let source = f.source.as_ref().and_then(|(_, loc)| source_id(&loc.file));
        coverage.push(json!({"id":id, "name":name, "source_id":source, "covered":visited}));
    }
    let lean_version = opts
        .whole
        .then(|| lean::pinned_version(opts.timeout_ms))
        .transpose()
        .context("error CSXX4004: incompatible Lean for whole-program replay")?;
    if opts.lean {
        lean::check(
            &evidence.lean,
            opts.timeout_ms,
            evidence.entries.len(),
            true,
        )
        .context("error CSXX4004: Lean replay failed")?;
    }
    let image = if opts.elf {
        Some(
            elf::compile(ir.context("missing ELF IR")?)
                .context("error CSXX4005: unable to produce closed x86-64 image")?,
        )
    } else {
        None
    };
    let independent = if opts.whole {
        let (source, n) = whole::export(
            program,
            &plan,
            opts.deny_overflow,
            entry_bits.context("error CSXX4001: missing closed entry result")?,
            image.as_deref(),
        )
        .context("error CSXX4001: cannot serialize typed program")?;
        lean::check(&source, opts.timeout_ms, n, false)
            .context("error CSXX4005: independent whole-program or machine check failed")?;
        Some(source)
    } else {
        None
    };
    let sources: Vec<_> = snapshot.sources.iter().enumerate().map(|(id, s)| {
        json!({"id":id, "file":s.path.file_name().unwrap_or_default().to_string_lossy(), "sha256":sha(&s.text)})
    }).collect();
    let report = json!({
        "schema":1,"compiler":env!("CARGO_PKG_VERSION"),"verified":true,
        "scope":if opts.whole {"all declared scalar methods and closed entry under the modeled semantics"}else{"annotated scalar methods under declared preconditions"},
        "whole":opts.whole,"coverage":coverage,"entry_id":program.entry,"whole_lean_sha256":independent.as_deref().map(sha),
        "lean_version":lean_version, "coverage_kind":if opts.whole {"feasible HIR paths from contract roots including predicates"} else {"syntactic HIR visits from contract roots including predicates"},
        "elf":opts.elf,"elf_sha256":image.as_deref().map(|b|format!("{:x}",Sha256::digest(b))),
        "machine_model":opts.elf.then_some("linux-x86_64-exit-group-v1"),
        "entry_result_bits":entry_bits,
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
        if let Some(source) = independent {
            fs::write(dir.join("Whole.lean"), source)?;
            fs::write(dir.join("RATTLE-LICENSE"), whole::LICENSE)?;
            fs::write(dir.join("RATTLE-NOTICE"), whole::NOTICE)?;
        }
        if let Some(bytes) = &image {
            fs::write(dir.join("program.elf"), bytes)?;
        }
        if let Some(ir) = ir {
            fs::write(dir.join("functions.ll"), ir)?;
        }
        fs::write(
            dir.join("report.json"),
            serde_json::to_string_pretty(&report)?,
        )?;
    }
    Ok(Verified { report, image })
}

// A model only suggests a constant. Both the graph and the independently
// serialized program must subsequently prove equality with those exact bits.
fn closed_result(g: &mut Graph, value: Term, timeout_ms: u64) -> Result<u32> {
    let ty = Sort::Bits(32, true);
    ensure!(g.sort(value) == ty, "expected int Main()");
    let result = g.input(ty, "result".into());
    let equal = g.eq(value, result);
    let (script, inputs) = g.script(equal, true);
    ensure!(inputs == [result], "unexpected input to closed program");
    let solver::Answer::Sat(values) =
        solver::solve(&script, &[format!("v{}", result.0)], timeout_ms)?
    else {
        bail!("no entry result");
    };
    let (bits, _) = model(g, &inputs, &values)?;
    Ok(u32::try_from(bits[0])?)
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
        candidate: bool,
    ) -> Result<bool> {
        let index = self.entries.len();
        let (script, inputs) = g.script(o.goal, o.exists);
        let vars: Vec<_> = inputs.iter().map(|t| format!("v{}", t.0)).collect();
        let answer = solver::solve(&script, &vars, opts.timeout_ms)
            .context("error CSXX4004: Z3 query failed")?;
        let witness = match answer {
            solver::Answer::Unsat if o.exists && candidate => return Ok(false),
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
        Ok(true)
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
