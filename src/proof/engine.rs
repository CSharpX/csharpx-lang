//! Symbolic execution of resolved scalar HIR. Only a root may contain a
//! loop. Helpers are expanded with their real bodies, never as axioms.
use super::{
    logic::{Graph, Sort, Term},
    translation,
};
use crate::{
    ast::{self, ContractKind as K},
    hir::{Builtin, Expr, ExprKind as E, Program, Stmt},
};
use anyhow::{Context, Result, bail, ensure};

pub(super) struct Target {
    pub name: String,
    pub loc: ast::Loc,
    params: Vec<String>,
    predicates: Vec<(K, String, ast::Loc)>,
}

pub(super) fn targets(files: &[ast::File]) -> Result<Vec<Target>> {
    let mut targets = Vec::new();
    for class in files.iter().flat_map(|f| &f.classes) {
        for m in class.methods.iter().filter(|m| !m.contracts.is_empty()) {
            let mut predicates = vec![];
            for c in &m.contracts {
                let method = class
                    .methods
                    .iter()
                    .find(|p| p.name == c.predicate)
                    .context("missing predicate")?;
                predicates.push((
                    c.kind,
                    format!("{}.{}", class.name, c.predicate),
                    method.loc.clone(),
                ));
            }
            targets.push(Target {
                name: format!("{}.{}", class.name, m.name),
                loc: m.loc.clone(),
                params: m.params.iter().map(|p| p.2.clone()).collect(),
                predicates,
            });
        }
    }
    ensure!(!targets.is_empty(), "no annotated methods found");
    Ok(targets)
}

pub(super) fn resolve(program: &Program, name: &str, loc: &ast::Loc) -> Result<usize> {
    let mut matches = program.functions.iter().enumerate().filter(|(_, f)| {
        f.source.as_ref().is_some_and(|(n, l)| {
            n == name && loc.file == l.file && loc.line == l.line && loc.column == l.column
        })
    });
    let (id, _) = matches
        .next()
        .with_context(|| format!("no resolved body for {name} at {loc}"))?;
    ensure!(
        matches.next().is_none(),
        "ambiguous resolved body for {name} at {loc}"
    );
    Ok(id)
}

#[derive(Clone)]
struct State {
    pc: Term,
    locals: Vec<Option<Term>>,
}
impl State {
    fn load(&self, i: usize) -> Result<Term> {
        self.locals[i].with_context(|| format!("local {i} is not definitely initialized"))
    }
}

pub(super) struct Obligation {
    pub label: String,
    pub goal: Term,
    pub exists: bool,
    pub line: usize,
}

struct Spec {
    id: usize,
    clauses: Vec<(K, usize)>,
}
impl Spec {
    fn of(&self, kind: K) -> impl Iterator<Item = usize> + '_ {
        self.clauses
            .iter()
            .filter_map(move |&(k, id)| (k == kind).then_some(id))
    }
}

pub(super) struct Engine<'a> {
    program: &'a Program,
    specs: &'a [Spec],
    root: &'a Spec,
    pub g: Graph,
    pub goals: Vec<Obligation>,
    pub paths: std::collections::BTreeMap<usize, Term>,
    pub deny_overflow: bool,
    line: usize,
    stack: Vec<usize>,
    loops: usize,
    in_loop: bool,
    steps: usize,
}

pub(super) struct Plan(Vec<Spec>);
impl Plan {
    pub fn bind(program: &Program, targets: &[Target]) -> Result<Self> {
        let mut specs = vec![];
        for t in targets {
            let id = resolve(program, &t.name, &t.loc)?;
            let mut clauses = vec![];
            for (k, name, loc) in &t.predicates {
                clauses.push((*k, resolve(program, name, loc)?));
            }
            specs.push(Spec { id, clauses });
        }
        Ok(Self(specs))
    }

    pub fn predicates(&self, id: usize) -> (Vec<usize>, Vec<usize>) {
        self.0
            .iter()
            .find(|s| s.id == id)
            .map(|s| (s.of(K::Requires).collect(), s.of(K::Ensures).collect()))
            .unwrap_or_default()
    }

    pub fn entry_covered(&self, program: &Program) -> bool {
        self.0.iter().any(|spec| {
            Some(spec.id) == program.entry
                && program.functions[spec.id].param_count == 0
                && spec.of(K::Requires).next().is_none()
                && spec.of(K::Ensures).next().is_some()
        })
    }

    pub fn verify<'a>(
        &'a self,
        program: &'a Program,
        index: usize,
        target: &Target,
        deny_overflow: bool,
        ir: Option<&str>,
    ) -> Result<(Engine<'a>, Option<Term>)> {
        let spec = &self.0[index];
        let mut e = Engine {
            program,
            specs: &self.0,
            root: spec,
            g: Graph::default(),
            goals: vec![],
            paths: Default::default(),
            deny_overflow,
            line: target.loc.line,
            stack: vec![],
            loops: 0,
            in_loop: false,
            steps: 0,
        };
        let function = &program.functions[spec.id];
        ensure!(
            function.param_count == target.params.len(),
            "parameter count changed during lowering"
        );
        let mut args = Vec::new();
        for (ty, name) in function.locals.iter().zip(&target.params) {
            args.push(e.g.input(Sort::of(ty)?, name.clone()));
        }
        let mut domain = e.g.lit(Sort::Bool, 1);
        e.stack.push(spec.id);
        for id in spec.of(K::Requires) {
            let req = e.invoke(id, &args, domain)?;
            domain = e.g.and(domain, req);
        }
        e.goals.push(Obligation {
            label: "nonempty input domain".into(),
            goal: domain,
            exists: true,
            line: e.line,
        });
        let result = e.body(spec.id, &args, domain)?;
        ensure!(
            e.loops == 1
                || (spec.of(K::Invariant).next().is_none()
                    && spec.of(K::Decreases).next().is_none()),
            "loop contracts require exactly one while or for loop"
        );
        if let Some(ir) = ir {
            ensure!(
                e.loops == 0,
                "LLVM translation checking requires an acyclic method"
            );
            let (safe, value) =
                translation::execute(&mut e.g, ir, spec.id, &args, Sort::of(&function.ret)?)?;
            e.require(domain, safe, "LLVM safety and return coverage");
            let eq = e.g.eq(result, value);
            e.require(domain, eq, "LLVM return value equals HIR");
            // A helper seen only while rejecting inadmissible inputs cannot
            // supply a witness of coverage for a legal root invocation.
            for path in e.paths.values_mut() {
                *path = e.g.and(domain, *path);
            }
        }
        Ok((e, (program.entry == Some(spec.id)).then_some(result)))
    }
}

impl Engine<'_> {
    fn tick(&mut self) -> Result<()> {
        self.steps += 1;
        ensure!(
            self.steps <= 8192 && self.goals.len() <= 1024,
            "proof expansion limit reached"
        );
        Ok(())
    }

    pub fn require(&mut self, pc: Term, prop: Term, label: impl Into<String>) {
        let skip = self.g.not(pc);
        let goal = self.g.or(skip, prop);
        self.goals.push(Obligation {
            label: label.into(),
            goal,
            exists: false,
            line: self.line,
        });
    }

    fn invoke(&mut self, id: usize, args: &[Term], pc: Term) -> Result<Term> {
        ensure!(
            self.stack.len() < 32 && !self.stack.contains(&id),
            "recursive or excessively deep proof call"
        );
        let line = self.line;
        self.stack.push(id);
        let specs = self.specs;
        if let Some(spec) = specs.iter().find(|s| s.id == id) {
            for pred in spec.of(K::Requires) {
                let prop = self.invoke(pred, args, pc)?;
                self.require(pc, prop, format!("callee precondition {}", self.name(pred)));
            }
        }
        let result = self
            .body(id, args, pc)
            .with_context(|| format!("while expanding {}", self.name(id)))?;
        self.stack.pop();
        self.line = line;
        Ok(result)
    }

    fn name(&self, id: usize) -> &str {
        self.program.functions[id]
            .source
            .as_ref()
            .map_or("<generated>", |s| &s.0)
    }

    fn body(&mut self, id: usize, args: &[Term], pc: Term) -> Result<Term> {
        self.tick()?;
        self.paths
            .entry(id)
            .and_modify(|seen| *seen = self.g.or(*seen, pc))
            .or_insert(pc);
        let f = &self.program.functions[id];
        let ret = Sort::of(&f.ret)?;
        ensure!(
            f.external.is_none() && !f.separate_frame,
            "external and async calls are unsupported"
        );
        ensure!(
            args.len() == f.param_count,
            "{} expects {} arguments, found {} (loop predicates take all initialized head slots)",
            self.name(id),
            f.param_count,
            args.len()
        );
        let mut s = State {
            pc,
            locals: vec![None; f.locals.len()],
        };
        for (i, &t) in args.iter().enumerate() {
            ensure!(
                self.g.sort(t) == Sort::of(&f.locals[i])?,
                "argument {} has the wrong type for {}",
                i + 1,
                self.name(id)
            );
            s.locals[i] = Some(t);
        }
        let mut returns = vec![];
        self.stmt(&mut s, &f.body, &mut returns)?;
        ensure!(!returns.is_empty(), "{} has no return", self.name(id));
        let ended = self.g.not(s.pc);
        self.require(pc, ended, format!("no fallthrough in {}", self.name(id)));
        let mut result = self.g.lit(ret, 0);
        for (path, value, line) in returns {
            ensure!(self.g.sort(value) == ret, "unsupported return conversion");
            if self.stack.len() == 1 {
                self.line = line;
                let mut actual = args.to_vec();
                actual.push(value);
                for pred in self.root.of(K::Ensures) {
                    let prop = self.invoke(pred, &actual, path)?;
                    self.require(path, prop, format!("postcondition {}", self.name(pred)));
                }
            }
            result = self.g.ite(path, value, result);
        }
        Ok(result)
    }

    fn stmt(
        &mut self,
        s: &mut State,
        stmt: &Stmt,
        returns: &mut Vec<(Term, Term, usize)>,
    ) -> Result<()> {
        self.tick()?;
        match stmt {
            Stmt::Located(line, b) => {
                self.line = *line;
                self.stmt(s, b, returns)
                    .with_context(|| format!("line {line}"))?;
            }
            Stmt::Block(items) => {
                for item in items {
                    self.stmt(s, item, returns)?;
                }
            }
            Stmt::Expr(expr) => self.effect(s, expr)?,
            Stmt::If(test, yes, no) => {
                let cond = self.expr(s, s.pc, test)?;
                let mut other = s.clone();
                let neg = self.g.not(cond);
                other.pc = self.g.and(s.pc, neg);
                s.pc = self.g.and(s.pc, cond);
                self.stmt(s, yes, returns)?;
                if let Some(no) = no {
                    self.stmt(&mut other, no, returns)?;
                }
                s.pc = self.g.or(s.pc, other.pc);
                for (slot, b) in s.locals.iter_mut().zip(other.locals) {
                    *slot = match (*slot, b) {
                        (Some(a), Some(b)) if a != b => Some(self.g.ite(cond, a, b)),
                        (Some(a), Some(_)) => Some(a),
                        _ => None,
                    };
                }
            }
            Stmt::Return(Some(x)) => {
                ensure!(
                    !self.in_loop || self.stack.len() > 1,
                    "early return in loop"
                );
                let value = self.expr(s, s.pc, x)?;
                returns.push((s.pc, value, self.line));
                s.pc = self.g.lit(Sort::Bool, 0);
            }
            Stmt::While(cond, body) => self.induction(s, cond, body, None)?,
            Stmt::For(init, Some(cond), step, body) => {
                if let Some(init) = init {
                    self.stmt(s, init, returns)?;
                }
                self.induction(s, cond, body, step.as_ref())?;
            }
            _ => bail!("unsupported statement in scalar proof"),
        }
        Ok(())
    }

    fn induction(
        &mut self,
        s: &mut State,
        cond: &Expr,
        body: &Stmt,
        step: Option<&Expr>,
    ) -> Result<()> {
        ensure!(
            self.stack.len() == 1 && self.loops == 0,
            "only one loop in the root method is supported"
        );
        self.loops += 1;
        let head_line = self.line;
        let inv = self
            .root
            .of(K::Invariant)
            .next()
            .context("loop needs an Invariant predicate")?;
        let dec = self
            .root
            .of(K::Decreases)
            .next()
            .context("loop needs a Decreases predicate")?;
        ensure!(
            self.root.of(K::Invariant).count() == 1 && self.root.of(K::Decreases).count() == 1,
            "expected one Invariant and one Decreases"
        );
        let slots: Vec<_> = s
            .locals
            .iter()
            .enumerate()
            .filter_map(|(i, t)| t.map(|_| i))
            .collect();
        let values = |state: &State| {
            slots
                .iter()
                .map(|&i| state.load(i))
                .collect::<Result<Vec<_>>>()
        };
        let base = self.invoke(inv, &values(s)?, s.pc)?;
        self.require(s.pc, base, "loop invariant at entry");
        // Parameters are immutable within the loop. Forget every other
        // initialized head value, including locals changed only by the step.
        let count = self.program.functions[self.root.id].param_count;
        for &i in slots.iter().filter(|&&i| i >= count) {
            let sort = self.g.sort(s.load(i)?);
            s.locals[i] = Some(self.g.input(sort, format!("head[{i}]")));
        }
        let head = values(s)?;
        let hypothesis = self.invoke(inv, &head, s.pc)?;
        let active = self.g.and(s.pc, hypothesis);
        let test = self.expr(s, active, cond)?;
        let mut next = s.clone();
        next.pc = self.g.and(active, test);
        let done = self.g.not(test);
        s.pc = self.g.and(active, done);
        let before = self.invoke(dec, &head, next.pc)?;
        let sort = self.g.sort(before);
        let (_, signed) = sort.bits()?;
        if signed {
            let zero = self.g.lit(sort, 0);
            let valid = self.g.app(Sort::Bool, "bvsge", &[before, zero]);
            self.require(next.pc, valid, "loop measure nonnegative");
        }
        self.in_loop = true;
        self.stmt(&mut next, body, &mut vec![])?;
        if let Some(step) = step {
            self.effect(&mut next, step)?;
        }
        self.in_loop = false;
        self.line = head_line;
        let updated = values(&next)?;
        let preserved = self.invoke(inv, &updated, next.pc)?;
        self.require(next.pc, preserved, "loop invariant preserved");
        let after = self.invoke(dec, &updated, next.pc)?;
        // A strictly decreasing sequence in the finite signed/unsigned
        // order is well founded even when the final step exits the loop.
        let less = self.g.app(
            Sort::Bool,
            if signed { "bvslt" } else { "bvult" },
            &[after, before],
        );
        self.require(next.pc, less, "loop measure strictly decreases");
        Ok(())
    }

    fn effect(&mut self, s: &mut State, x: &Expr) -> Result<()> {
        if let E::Sequence(a, b) = &x.kind {
            self.effect(s, a)?;
            return self.effect(s, b);
        }
        if let E::Assign {
            target, op, value, ..
        } = &x.kind
        {
            let E::Load(i) = target.kind else {
                bail!("only local assignments are supported")
            };
            if self.in_loop && self.stack.len() == 1 {
                ensure!(
                    i >= self.program.functions[self.root.id].param_count,
                    "loop must not change method parameters"
                );
            }
            let rhs = self.expr(s, s.pc, value)?;
            let result = match op {
                Some(op) => self.binary(s.pc, op, s.load(i)?, rhs)?,
                None => rhs,
            };
            ensure!(
                self.g.sort(result) == Sort::of(&target.ty)?,
                "unsupported local conversion"
            );
            s.locals[i] = Some(result);
        } else {
            self.expr(s, s.pc, x)?;
        }
        Ok(())
    }

    fn expr(&mut self, s: &State, pc: Term, x: &Expr) -> Result<Term> {
        self.tick()?;
        let ty = Sort::of(&x.ty)?;
        let value = match &x.kind {
            E::Const(n) => self.g.lit(ty, *n as u64),
            E::Load(i) => s.load(*i)?,
            E::Unary(op, arg) => {
                let a = self.expr(s, pc, arg)?;
                match op.as_str() {
                    "!" => self.g.not(a),
                    "~" => self.g.app(ty, "bvnot", &[a]),
                    "-" | "checked-" => {
                        let zero = self.g.lit(ty, 0);
                        self.binary(pc, op, zero, a)?
                    }
                    _ => bail!("unsupported unary operator {op}"),
                }
            }
            E::Widen(arg) => {
                let a = self.expr(s, pc, arg)?;
                self.convert(pc, a, ty, false)?
            }
            E::Builtin(b @ (Builtin::NumericCast | Builtin::CheckedNumericCast), args)
                if args.len() == 1 =>
            {
                let a = self.expr(s, pc, &args[0])?;
                self.convert(pc, a, ty, matches!(b, Builtin::CheckedNumericCast))?
            }
            E::Binary(op, a, b) => {
                let left = self.expr(s, pc, a)?;
                let path = match op.as_str() {
                    "&&" => self.g.and(pc, left),
                    "||" => {
                        let skip = self.g.not(left);
                        self.g.and(pc, skip)
                    }
                    _ => pc,
                };
                let right = self.expr(s, path, b)?;
                self.binary(pc, op, left, right)?
            }
            E::Choice(test, a, Some(b)) => {
                let cond = self.expr(s, pc, test)?;
                let yes = self.g.and(pc, cond);
                let neg = self.g.not(cond);
                let no = self.g.and(pc, neg);
                let av = self.expr(s, yes, a)?;
                let bv = self.expr(s, no, b)?;
                self.g.ite(cond, av, bv)
            }
            E::Call(id, args) => {
                let actual = args
                    .iter()
                    .map(|x| self.expr(s, pc, x))
                    .collect::<Result<Vec<_>>>()?;
                self.invoke(*id, &actual, pc)?
            }
            E::Assign { .. } => bail!("assignments are only supported as statements or loop steps"),
            _ => bail!("unsupported expression in scalar proof"),
        };
        ensure!(ty == self.g.sort(value), "unsupported implicit conversion");
        Ok(value)
    }
}
