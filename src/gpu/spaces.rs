//! Atlas A2/A3 uses distinct pointer types for GM and private arrays. Infer
//! equality constraints once per helper, then instantiate its signature at
//! each call. A helper used by both address spaces stays polymorphic.
use super::emit;
use crate::hir::{self, Builtin, Expr, ExprKind as E, Type, walk};
use anyhow::{Context, Result, bail};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Space {
    Global,
    Private,
    Slot(usize),
    #[default]
    Null,
}
use Space::*;

#[derive(Clone, Default)]
pub(super) struct Signature {
    pub slots: Vec<Space>,
    pub output: Space,
    // Slot terms in a closed signature refer only to formal parameters.
    equal: Vec<(usize, Space)>,
}

fn actual(summaries: &[Signature], term: Space, args: &[Expr]) -> Result<Space> {
    if let Slot(i) = term {
        let arg = space(summaries, &args[i])?;
        // A bare null argument needs a concrete template parameter.
        return Ok(if arg == Null { Global } else { arg });
    }
    Ok(term)
}

fn space(summaries: &[Signature], e: &Expr) -> Result<Space> {
    Ok(match &e.kind {
        E::Load(i) => Slot(*i),
        E::Static(i) if *i >= 12 => Global,
        E::Null | E::Builtin(Builtin::DefaultValue, _) => Null,
        E::Builtin(Builtin::StackBytes(_), _) | E::Address(_) => Private,
        E::Sequence(_, value) => space(summaries, value)?,
        E::Assign { target, .. } => space(summaries, target)?,
        E::Binary(op, a, _) if matches!(op.as_str(), "ptr+" | "ptr-") => space(summaries, a)?,
        E::Binary(op, _, b) if op == "revptr+" => space(summaries, b)?,
        E::Choice(_, a, Some(b)) => {
            let yes = space(summaries, a)?;
            if yes == Null {
                space(summaries, b)?
            } else {
                yes
            }
        }
        E::Call(id, args) => actual(summaries, summaries[*id].output, args)?,
        _ => bail!("cannot verify AIV address space for '{}'", e.ty),
    })
}

impl Signature {
    pub(super) fn expression(&self, e: &Expr, summaries: &[Signature]) -> Result<Space> {
        Ok(match space(summaries, e)? {
            Slot(i) => self.slots[i],
            term => term,
        })
    }
}

struct Solver<'a> {
    linked: Vec<Space>,
    origins: Vec<usize>,
    summaries: &'a [Signature],
    line: usize,
}

impl Solver<'_> {
    fn find(&mut self, mut space: Space) -> Space {
        while let Slot(i) = space {
            let next = self.linked[i];
            if next == space {
                break;
            }
            if let Slot(j) = next {
                self.linked[i] = self.linked[j];
            }
            space = next;
        }
        space
    }

    fn unify(&mut self, left: Space, right: Space) -> Result<()> {
        let a = self.find(left);
        let b = self.find(right);
        let (child, root) = match (a, b) {
            _ if a == b || a == Null || b == Null => return Ok(()),
            // Always keep an input parameter in preference to a local.
            (Slot(i), Slot(j)) => (i.max(j), Slot(i.min(j))),
            (Slot(i), known) | (known, Slot(i)) => (i, known),
            _ => {
                let line = |s| {
                    if let Slot(i) = s {
                        self.origins[i]
                    } else {
                        self.line
                    }
                };
                bail!(
                    "AIV address space conflict between {a:?} (line {}) and {b:?} (line {}). Keep GM and private cursors separate.",
                    line(left),
                    line(right)
                )
            }
        };
        self.linked[child] = root;
        self.origins[child] = self.line;
        Ok(())
    }

    fn visit(&mut self, e: &Expr) -> Result<()> {
        match &e.kind {
            E::Assign {
                target,
                value,
                op: None,
                ..
            } if matches!(target.ty, Type::Pointer(_)) => self.unify(
                space(self.summaries, target)?,
                space(self.summaries, value)?,
            )?,
            E::Choice(_, a, Some(b)) if matches!(e.ty, Type::Pointer(_)) => {
                self.unify(space(self.summaries, a)?, space(self.summaries, b)?)?
            }
            E::Binary(op, a, b) if op == "ptrdiff" => {
                self.unify(space(self.summaries, a)?, space(self.summaries, b)?)?
            }
            E::Call(id, args) => {
                for &(i, term) in &self.summaries[*id].equal {
                    self.unify(
                        actual(self.summaries, Slot(i), args)?,
                        actual(self.summaries, term, args)?,
                    )?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn resolve(&mut self, i: usize, params: usize) -> Space {
        match self.find(Slot(i)) {
            // A null-only pointer has no incoming memory. Give it the ABI type.
            Slot(id) if id >= params => Global,
            other => other,
        }
    }
}

pub(super) fn infer(
    program: &mut hir::Program,
    entries: &HashSet<String>,
    order: &[usize],
) -> Result<Vec<Signature>> {
    let mut summaries = vec![Signature::default(); program.functions.len()];
    // Only the entry may declare shared arrays. Both its lane locals and
    // these arrays live in UB. Ordinary scalar helpers stay polymorphic.
    for (id, f) in program.functions.iter().enumerate() {
        if f.external
            .as_deref()
            .is_some_and(|s| s.starts_with("gpu_shared_"))
        {
            summaries[id].output = Private;
        }
    }
    for &id in order {
        let f = &mut program.functions[id];
        let entry = entries.contains(emit::name(f)?);
        let (name, loc) = f.source.as_ref().unwrap();
        let result = f.locals.len();
        let mut solver = Solver {
            linked: (0..=result).map(Slot).collect(),
            origins: vec![loc.line; result + 1],
            summaries: &summaries,
            line: loc.line,
        };
        if entry {
            for (i, param) in f.locals[..f.param_count].iter().enumerate() {
                if matches!(param, Type::Pointer(_)) {
                    solver.unify(Slot(i), Global)?;
                }
            }
        }
        let mut status = Ok(());
        walk::roots(&mut f.body, loc.line, &mut |root, at, kind| {
            if status.is_err() {
                return;
            }
            solver.line = at;
            if kind == walk::Root::Return && matches!(root.ty, Type::Pointer(_)) {
                status =
                    space(solver.summaries, root).and_then(|src| solver.unify(Slot(result), src));
            }
            walk::expr(root, false, &mut |expr, _| {
                if status.is_ok() {
                    status = solver.visit(expr);
                }
            });
        });
        status.with_context(|| format!("{}:{}: {name}", loc.file.display(), solver.line))?;
        let slots: Vec<_> = (0..result)
            .map(|i| solver.resolve(i, f.param_count))
            .collect();
        let equal = slots[..f.param_count]
            .iter()
            .copied()
            .enumerate()
            .filter(|(i, term)| *term != Slot(*i) && matches!(f.locals[*i], Type::Pointer(_)))
            .collect();
        summaries[id] = Signature {
            slots,
            output: solver.resolve(result, f.param_count),
            equal,
        };
    }
    Ok(summaries)
}
