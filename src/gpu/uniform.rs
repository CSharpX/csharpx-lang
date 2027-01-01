//! Conservative SIMT convergence analysis. Facts only change from uniform to
//! varying. Revisit calls and loop back-edges until no fact changes. The CPU
//! reference has dynamic checks and can exercise intentionally invalid inputs.
use super::{Backend, check::Module};
use crate::hir::{Expr, ExprKind as E, Stmt as S};
use anyhow::{Result, bail};
use std::collections::HashSet;

pub(super) fn validate(module: &Module, backend: Backend) -> Result<()> {
    if module.barriers.is_empty() {
        return Ok(());
    }
    if backend != Backend::Cpu {
        check_scope(module, backend, false)?;
    }
    // A block-uniform predicate (e.g. blockIdx.x == 0) is not necessarily
    // grid-uniform. Check grid convergence even on the CPU reference path.
    if module.barriers.iter().any(|&id| module.sync[id].grid) {
        check_scope(module, backend, true)?;
    }
    Ok(())
}

fn check_scope(module: &Module, backend: Backend, grid: bool) -> Result<()> {
    let functions = &module.program.functions;
    let mut state = Analysis {
        module,
        backend,
        grid,
        locals: functions
            .iter()
            .enumerate()
            .map(|(id, f)| {
                let mut varying = vec![false; f.locals.len()];
                // A write through an alias can depend on the current lane.
                // Merely passing an address to a read-only helper cannot.
                for &i in &module.effects[id].indirect_writes {
                    varying[i] = true;
                }
                varying
            })
            .collect(),
        results: vec![false; functions.len()],
        loops: HashSet::new(),
        next_loop: 0,
        active: Vec::new(),
        changed: false,
        function: 0,
        line: 0,
    };
    loop {
        state.next_loop = 0;
        state.changed = false;
        for (i, f) in functions.iter().enumerate() {
            if f.external.is_some() {
                continue;
            }
            state.function = i;
            state.line = f.source.as_ref().unwrap().1.line;
            state.stmt(&f.body, false)?;
        }
        if !state.changed {
            return Ok(());
        }
    }
}

struct Analysis<'a> {
    module: &'a Module,
    backend: Backend,
    grid: bool,
    locals: Vec<Vec<bool>>,
    results: Vec<bool>,
    loops: HashSet<usize>,
    next_loop: usize,
    active: Vec<usize>,
    changed: bool,
    function: usize,
    line: usize,
}

#[derive(Default)]
struct Exit {
    returned: bool,
    jumped: bool,
}
impl Exit {
    fn merge(&mut self, other: Self) {
        self.returned |= other.returned;
        self.jumped |= other.jumped;
    }
    fn any(&self) -> bool {
        self.returned || self.jumped
    }
}

impl Analysis<'_> {
    fn varying(&mut self, id: usize, slot: usize) {
        self.changed |= !self.locals[id][slot];
        self.locals[id][slot] = true;
    }

    fn expr(&mut self, expr: &Expr, guarded: bool) -> Result<bool> {
        Ok(match &expr.kind {
            E::Const(_) | E::Float(_) => false,
            // threadIdx, then blockIdx, blockDim, gridDim.
            E::Static(i) => *i < if self.grid { 6 } else { 3 },
            E::Load(i) => self.locals[self.function][*i],
            E::Address(_) => true,
            E::Deref(p) => {
                self.expr(p, guarded)?;
                true
            }
            E::Widen(x) | E::Unary(_, x) | E::Field(x, _) => self.expr(x, guarded)?,
            E::Struct(seed, fields) => {
                let mut varying = false;
                if let Some(s) = seed {
                    varying |= self.expr(s, guarded)?;
                }
                for (_, value) in fields {
                    varying |= self.expr(value, guarded)?;
                }
                varying
            }
            E::Binary(op, a, b) => {
                let left = self.expr(a, guarded)?;
                let short = left && matches!(op.as_str(), "&&" | "||");
                left | self.expr(b, guarded || short)?
            }
            E::Sequence(a, b) => {
                self.expr(a, guarded)?;
                self.expr(b, guarded)?
            }
            E::Choice(test, yes, no) => {
                let cond = self.expr(test, guarded)?;
                let mut result = cond | self.expr(yes, guarded || cond)?;
                if let Some(no) = no {
                    result |= self.expr(no, guarded || cond)?;
                }
                result
            }
            E::Assign {
                target, op, value, ..
            } => {
                let lhs = self.expr(target, guarded)?;
                let varying = self.expr(value, guarded)? || (op.is_some() && lhs);
                // Conservatively taint the entire value after a lane-varying
                // write, including writes through a chain of nested fields.
                let mut owner = &**target;
                while let E::Field(parent, _) = &owner.kind {
                    owner = parent;
                }
                if (guarded || varying)
                    && let E::Load(i) = owner.kind
                {
                    self.varying(self.function, i);
                }
                varying
            }
            E::Builtin(_, args) => {
                let mut changed = false;
                for a in args {
                    changed |= self.expr(a, guarded)?;
                }
                changed
            }
            E::Call(id, args) => {
                let sync = self.module.sync[*id];
                let callee = &self.module.program.functions[*id];
                let symbol = callee.external.as_deref();
                let needs_convergence = if self.grid {
                    sync.grid
                } else {
                    sync.block || (sync.warp && self.backend != Backend::Nvidia)
                };
                if guarded && needs_convergence {
                    let (caller, loc) = self.module.program.functions[self.function]
                        .source
                        .as_ref()
                        .unwrap();
                    let target = callee.source.as_ref().unwrap().0.as_str();
                    if self.grid {
                        bail!(
                            "{}:{}: {caller} reaches '{target}' under possibly divergent grid control flow. All blocks must reach each grid barrier.",
                            loc.file.display(),
                            self.line
                        );
                    }
                    bail!(
                        "{}:{}: {caller} reaches '{target}' under possibly divergent control flow. Move the collective outside the lane-dependent branch and mask the data.",
                        loc.file.display(),
                        self.line
                    );
                }
                let mut varying = false;
                for (i, arg) in args.iter().enumerate() {
                    let arg = self.expr(arg, guarded)?;
                    if arg && symbol.is_none() {
                        self.varying(*id, i);
                    }
                    varying |= arg;
                }
                match symbol {
                    None => self.results[*id],
                    Some(_) if sync.block => self.grid && sync.vote, // uniform per block
                    Some(name) => {
                        sync.warp
                            || name.starts_with("gpu_atomic_")
                            || name.starts_with("gpu_image_")
                            || varying
                    }
                }
            }
            _ => true, // unsupported expressions are diagnosed during emission
        })
    }

    fn loop_body(
        &mut self,
        test: Option<&Expr>,
        body: &S,
        update: Option<&Expr>,
        guarded: bool,
    ) -> Result<Exit> {
        let id = self.next_loop;
        self.next_loop += 1;
        self.active.push(id);
        let mut masked = guarded || self.loops.contains(&id);
        if let Some(test) = test
            && self.expr(test, masked)?
        {
            self.changed |= self.loops.insert(id);
            masked = true;
        }
        let exit = self.stmt(body, masked)?;
        if let Some(step) = update {
            self.expr(step, masked || exit.any())?;
        }
        self.active.pop();
        // break/continue diverge only within this loop. A return affects the
        // enclosing region and every enclosing iteration.
        Ok(Exit {
            returned: exit.returned,
            jumped: false,
        })
    }

    fn stmt(&mut self, stmt: &S, guarded: bool) -> Result<Exit> {
        let mut exit = Exit::default();
        match stmt {
            S::Located(line, body) => {
                self.line = *line;
                return self.stmt(body, guarded);
            }
            S::Block(items) => {
                for s in items {
                    let next = self.stmt(s, guarded || exit.any())?;
                    exit.merge(next);
                }
            }
            S::Expr(e) => {
                self.expr(e, guarded)?;
            }
            S::If(test, yes, no) => {
                let masked = self.expr(test, guarded)? || guarded;
                exit.merge(self.stmt(yes, masked)?);
                if let Some(no) = no {
                    exit.merge(self.stmt(no, masked)?);
                }
            }
            S::While(test, body) | S::Do(test, body) => {
                return self.loop_body(Some(test), body, None, guarded);
            }
            S::For(init, test, step, body) => {
                if let Some(init) = init {
                    exit.merge(self.stmt(init, guarded)?);
                }
                exit.merge(self.loop_body(
                    test.as_ref(),
                    body,
                    step.as_ref(),
                    guarded || exit.any(),
                )?);
            }
            S::Return(value) => {
                if let Some(e) = value
                    && (self.expr(e, guarded)? || guarded)
                {
                    self.changed |= !self.results[self.function];
                    self.results[self.function] = true;
                }
                if guarded {
                    exit.returned = true;
                    for &id in &self.active {
                        self.changed |= self.loops.insert(id);
                    }
                }
            }
            S::Break | S::Continue if guarded => {
                exit.jumped = true;
                if let Some(&id) = self.active.last() {
                    self.changed |= self.loops.insert(id);
                }
            }
            _ => {}
        }
        Ok(exit)
    }
}
