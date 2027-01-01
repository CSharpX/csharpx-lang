//! Symbolic execution of resolved scalar, value-struct, and Span<T> HIR.
//! Pure QF_BV encoding (compatible with both Z3 and Lean 4 `bv_decide`):
//! value structs flatten into recursive field tuples, and Span<T> /
//! ReadOnlySpan<T> views use exact Ackermannization over unbounded `i32`
//! lengths (`0 <= len <= int.MaxValue`) with full slice-offset aliasing.
use super::{
    logic::{Graph, Sort, Term},
    translation,
};
use crate::{
    ast::{self, ContractKind as K, Type},
    hir::{Builtin, Expr, ExprKind as E, Program, Stmt},
};
use anyhow::{Context, Result, bail, ensure};
use std::collections::HashMap;

pub(super) struct Target {
    pub name: String,
    pub resolve_name: String,
    pub loc: ast::Loc,
    params: Vec<String>,
    predicates: Vec<(K, String, ast::Loc)>,
}

pub(super) struct StructInvariant {
    pub struct_name: String,
    pub display_predicate: String,
    pub resolve_predicate: String,
    pub loc: ast::Loc,
}

pub(super) fn targets_and_invariants(
    files: &[ast::File],
) -> Result<(Vec<Target>, Vec<StructInvariant>)> {
    let mut invariants = Vec::new();
    for st in files.iter().flat_map(|f| &f.structs) {
        if st.contracts.is_empty() {
            continue;
        }
        let table_name = ast::struct_members(&st.name);
        let table_cls = files
            .iter()
            .flat_map(|f| &f.classes)
            .find(|c| c.name == table_name)
            .with_context(|| format!("missing member table for struct {}", st.name))?;
        for c in &st.contracts {
            if c.kind == K::Invariant {
                let method = table_cls
                    .methods
                    .iter()
                    .find(|m| m.name == c.predicate)
                    .with_context(|| {
                        format!(
                            "missing struct invariant predicate {}.{}",
                            st.name, c.predicate
                        )
                    })?;
                invariants.push(StructInvariant {
                    struct_name: st.name.clone(),
                    display_predicate: format!("{}.{}", st.name, c.predicate),
                    resolve_predicate: format!("{}.{}", table_name, c.predicate),
                    loc: method.loc.clone(),
                });
            }
        }
    }

    let mut targets = Vec::new();
    for class in files.iter().flat_map(|f| &f.classes) {
        let display_owner = ast::struct_owner(&class.name).unwrap_or_else(|| class.name.clone());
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
                name: format!("{}.{}", display_owner, m.name),
                resolve_name: format!("{}.{}", class.name, m.name),
                loc: m.loc.clone(),
                params: m.params.iter().map(|p| p.2.clone()).collect(),
                predicates,
            });
        }
    }
    ensure!(!targets.is_empty(), "no annotated methods found");
    Ok((targets, invariants))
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum SymVal {
    Void,
    Scalar(Term),
    Struct {
        name: String,
        fields: Vec<SymVal>,
    },
    Span {
        backing_id: usize,
        elem_ty: Type,
        offset: Term,
        len: Term,
    },
    /// Frame-relative reference into the immediate caller's local slot (for struct `<ctor>` / instance helpers).
    CallerSlot(usize),
}

impl SymVal {
    fn scalar(&self) -> Result<Term> {
        match self {
            Self::Scalar(t) => Ok(*t),
            _ => bail!("expected a scalar proof value"),
        }
    }
}

#[derive(Clone)]
struct SpanBacking {
    name: String,
    elem_ty: Type,
    zero_init: bool,
    raw_reads: Vec<(Term, SymVal)>,
    writes: Vec<(Term, Term, SymVal)>,
}

#[derive(Clone)]
struct State {
    pc: Term,
    locals: Vec<Option<SymVal>>,
}

impl State {
    fn load(&self, i: usize) -> Result<SymVal> {
        self.locals[i]
            .clone()
            .with_context(|| format!("local {i} is not definitely initialized"))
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
    structs: HashMap<&'a str, &'a ast::Struct>,
    struct_invariants: &'a HashMap<String, Vec<(String, usize)>>,
    specs: &'a [Spec],
    root: &'a Spec,
    pub g: Graph,
    pub goals: Vec<Obligation>,
    pub paths: std::collections::BTreeMap<usize, Term>,
    pub deny_overflow: bool,
    span_backings: Vec<SpanBacking>,
    line: usize,
    stack: Vec<usize>,
    loops: usize,
    in_loop: bool,
    steps: usize,
}

pub(super) struct Plan {
    specs: Vec<Spec>,
    struct_invariants: HashMap<String, Vec<(String, usize)>>,
}

impl Plan {
    pub fn bind(
        program: &Program,
        targets: &[Target],
        invariants: &[StructInvariant],
    ) -> Result<Self> {
        let mut specs = vec![];
        for t in targets {
            let id = resolve(program, &t.resolve_name, &t.loc)?;
            let mut clauses = vec![];
            for (k, name, loc) in &t.predicates {
                clauses.push((*k, resolve(program, name, loc)?));
            }
            specs.push(Spec { id, clauses });
        }
        let mut struct_invariants: HashMap<String, Vec<(String, usize)>> = HashMap::new();
        for inv in invariants {
            let pred_id = resolve(program, &inv.resolve_predicate, &inv.loc)?;
            struct_invariants
                .entry(inv.struct_name.clone())
                .or_default()
                .push((inv.display_predicate.clone(), pred_id));
        }
        Ok(Self {
            specs,
            struct_invariants,
        })
    }

    pub fn predicates(&self, id: usize) -> (Vec<usize>, Vec<usize>) {
        self.specs
            .iter()
            .find(|s| s.id == id)
            .map(|s| (s.of(K::Requires).collect(), s.of(K::Ensures).collect()))
            .unwrap_or_default()
    }

    pub fn entry_covered(&self, program: &Program) -> bool {
        self.specs.iter().any(|spec| {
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
        let spec = &self.specs[index];
        let structs: HashMap<&str, &ast::Struct> = program
            .structs
            .iter()
            .map(|s| (s.name.as_str(), s))
            .collect();
        let mut e = Engine {
            program,
            structs,
            struct_invariants: &self.struct_invariants,
            specs: &self.specs,
            root: spec,
            g: Graph::default(),
            goals: vec![],
            paths: Default::default(),
            deny_overflow,
            span_backings: vec![],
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
        let mut domain = e.g.lit(Sort::Bool, 1);
        for (ty, name) in function.locals.iter().zip(&target.params) {
            let (val, valid) = e.fresh_input(ty, name)?;
            domain = e.g.and(domain, valid);
            args.push(val);
        }
        e.stack.push(spec.id);
        for (ty, val) in function.locals[..function.param_count].iter().zip(&args) {
            let inv_cond = e.eval_type_invariants(ty, val, domain)?;
            domain = e.g.and(domain, inv_cond);
        }
        for id in spec.of(K::Requires) {
            let req = e.invoke(id, &args, domain, None)?.scalar()?;
            domain = e.g.and(domain, req);
        }
        e.goals.push(Obligation {
            label: "nonempty input domain".into(),
            goal: domain,
            exists: true,
            line: e.line,
        });
        let result = e.body(spec.id, &args, domain, None)?;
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
            let scalar_args = args
                .iter()
                .map(SymVal::scalar)
                .collect::<Result<Vec<_>>>()
                .context("LLVM translation checking supports scalar parameters only")?;
            let scalar_res = result
                .scalar()
                .context("LLVM translation checking supports scalar return types only")?;
            let (safe, value) = translation::execute(
                &mut e.g,
                ir,
                spec.id,
                &scalar_args,
                Sort::of(&function.ret)?,
            )?;
            e.require(domain, safe, "LLVM safety and return coverage");
            let eq = e.g.eq(scalar_res, value);
            e.require(domain, eq, "LLVM return value equals HIR");
            for path in e.paths.values_mut() {
                *path = e.g.and(domain, *path);
            }
        }
        let entry_scalar = if program.entry == Some(spec.id) {
            result.scalar().ok()
        } else {
            None
        };
        Ok((e, entry_scalar))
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

    fn fresh_input(&mut self, ty: &Type, label: &str) -> Result<(SymVal, Term)> {
        let mut valid = self.g.lit(Sort::Bool, 1);
        if ty.span_view() {
            let elem_ty = ty
                .view_element()
                .context("expected concrete Span<T> element type")?;
            let _ = self.zero_val(&elem_ty)?; // validate element type is representable in QF_BV
            let len = self
                .g
                .input(Sort::Bits(32, true), format!("{label}.Length"));
            let zero = self.g.lit(Sort::Bits(32, true), 0);
            let nonneg = self.g.app(Sort::Bool, "bvsge", &[len, zero]);
            valid = self.g.and(valid, nonneg);
            let backing_id = self.span_backings.len();
            self.span_backings.push(SpanBacking {
                name: label.to_owned(),
                elem_ty: elem_ty.clone(),
                zero_init: false,
                raw_reads: Vec::new(),
                writes: Vec::new(),
            });
            return Ok((
                SymVal::Span {
                    backing_id,
                    elem_ty,
                    offset: zero,
                    len,
                },
                valid,
            ));
        }
        if let Type::Struct(name) = ty {
            let st = *self
                .structs
                .get(name.as_str())
                .with_context(|| format!("unknown struct '{name}' in proof"))?;
            ensure!(
                !st.is_ref && st.inline_array.is_none(),
                "unsupported ref/inline-array struct '{name}' in proof"
            );
            let mut fields = Vec::with_capacity(st.fields.len());
            for (_, fty, fname) in &st.fields {
                let (fval, fvalid) = self.fresh_input(fty, &format!("{label}.{fname}"))?;
                valid = self.g.and(valid, fvalid);
                fields.push(fval);
            }
            return Ok((
                SymVal::Struct {
                    name: name.clone(),
                    fields,
                },
                valid,
            ));
        }
        let sort = Sort::of(ty)?;
        Ok((SymVal::Scalar(self.g.input(sort, label.to_owned())), valid))
    }

    fn zero_val(&mut self, ty: &Type) -> Result<SymVal> {
        if *ty == Type::Void {
            return Ok(SymVal::Void);
        }
        if ty.span_view() {
            let elem_ty = ty
                .view_element()
                .context("expected concrete Span<T> element type")?;
            let _ = self.zero_val(&elem_ty)?;
            let zero = self.g.lit(Sort::Bits(32, true), 0);
            let backing_id = self.span_backings.len();
            self.span_backings.push(SpanBacking {
                name: "<empty>".into(),
                elem_ty: elem_ty.clone(),
                zero_init: true,
                raw_reads: Vec::new(),
                writes: Vec::new(),
            });
            return Ok(SymVal::Span {
                backing_id,
                elem_ty,
                offset: zero,
                len: zero,
            });
        }
        if let Type::Struct(name) = ty {
            let st = *self
                .structs
                .get(name.as_str())
                .with_context(|| format!("unknown struct '{name}' in proof"))?;
            ensure!(
                !st.is_ref && st.inline_array.is_none(),
                "unsupported ref/inline-array struct '{name}' in proof"
            );
            let fields = st
                .fields
                .iter()
                .map(|(_, fty, _)| self.zero_val(fty))
                .collect::<Result<Vec<_>>>()?;
            return Ok(SymVal::Struct {
                name: name.clone(),
                fields,
            });
        }
        let sort = Sort::of(ty)?;
        Ok(SymVal::Scalar(self.g.lit(sort, 0)))
    }

    fn matches_type(&self, val: &SymVal, ty: &Type) -> Result<bool> {
        match (val, ty) {
            (SymVal::Void, Type::Void) => Ok(true),
            (SymVal::CallerSlot(_), Type::ByRef(..)) => Ok(true),
            (SymVal::Span { elem_ty, .. }, t) if t.span_view() => {
                Ok(t.view_element().as_ref() == Some(elem_ty))
            }
            (SymVal::Struct { name, fields }, Type::Struct(expected)) if name == expected => {
                let Some(st) = self.structs.get(name.as_str()) else {
                    return Ok(false);
                };
                if fields.len() != st.fields.len() {
                    return Ok(false);
                }
                for (fval, (_, fty, _)) in fields.iter().zip(&st.fields) {
                    if !self.matches_type(fval, fty)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (SymVal::Scalar(term), t) => Ok(self.g.sort(*term) == Sort::of(t)?),
            _ => Ok(false),
        }
    }

    fn ite_val(&mut self, cond: Term, a: &SymVal, b: &SymVal) -> Result<SymVal> {
        if a == b {
            return Ok(a.clone());
        }
        match (a, b) {
            (SymVal::Void, SymVal::Void) => Ok(SymVal::Void),
            (SymVal::Scalar(ta), SymVal::Scalar(tb)) => {
                Ok(SymVal::Scalar(self.g.ite(cond, *ta, *tb)))
            }
            (
                SymVal::Struct {
                    name: na,
                    fields: fa,
                },
                SymVal::Struct {
                    name: nb,
                    fields: fb,
                },
            ) if na == nb && fa.len() == fb.len() => {
                let mut fields = Vec::with_capacity(fa.len());
                for (va, vb) in fa.iter().zip(fb) {
                    fields.push(self.ite_val(cond, va, vb)?);
                }
                Ok(SymVal::Struct {
                    name: na.clone(),
                    fields,
                })
            }
            (
                SymVal::Span {
                    backing_id: ba,
                    elem_ty: ea,
                    offset: oa,
                    len: la,
                },
                SymVal::Span {
                    backing_id: bb,
                    elem_ty: eb,
                    offset: ob,
                    len: lb,
                },
            ) if ba == bb && ea == eb => Ok(SymVal::Span {
                backing_id: *ba,
                elem_ty: ea.clone(),
                offset: self.g.ite(cond, *oa, *ob),
                len: self.g.ite(cond, *la, *lb),
            }),
            _ => bail!(
                "incompatible branch values in proof (e.g. conditional spans from distinct buffers)"
            ),
        }
    }

    fn equal_val(&mut self, a: &SymVal, b: &SymVal) -> Result<Term> {
        match (a, b) {
            (SymVal::Scalar(ta), SymVal::Scalar(tb)) => Ok(self.g.eq(*ta, *tb)),
            (
                SymVal::Struct {
                    name: na,
                    fields: fa,
                },
                SymVal::Struct {
                    name: nb,
                    fields: fb,
                },
            ) if na == nb && fa.len() == fb.len() => {
                let mut acc = self.g.lit(Sort::Bool, 1);
                for (va, vb) in fa.iter().zip(fb) {
                    let feq = self.equal_val(va, vb)?;
                    acc = self.g.and(acc, feq);
                }
                Ok(acc)
            }
            _ => bail!("unsupported structural equality in proof"),
        }
    }

    fn eval_type_invariants(&mut self, ty: &Type, val: &SymVal, pc: Term) -> Result<Term> {
        let mut conj = self.g.lit(Sort::Bool, 1);
        if let Type::Struct(name) = ty
            && let SymVal::Struct { fields, .. } = val
        {
            if let Some(&st) = self.structs.get(name.as_str()) {
                for (fval, (_, fty, _)) in fields.iter().zip(&st.fields) {
                    let sub = self.eval_type_invariants(fty, fval, pc)?;
                    conj = self.g.and(conj, sub);
                }
            }
            if let Some(invs) = self.struct_invariants.get(name) {
                for (_, pred_id) in invs {
                    if !self.stack.contains(pred_id) {
                        let ok = self
                            .invoke(*pred_id, std::slice::from_ref(val), pc, None)?
                            .scalar()?;
                        conj = self.g.and(conj, ok);
                    }
                }
            }
        }
        Ok(conj)
    }

    fn require_type_invariants(&mut self, ty: &Type, val: &SymVal, pc: Term) -> Result<()> {
        if let Type::Struct(name) = ty
            && let SymVal::Struct { fields, .. } = val
        {
            if let Some(&st) = self.structs.get(name.as_str()) {
                for (fval, (_, fty, _)) in fields.iter().zip(&st.fields) {
                    self.require_type_invariants(fty, fval, pc)?;
                }
            }
            if let Some(invs) = self.struct_invariants.get(name) {
                for (display, pred_id) in invs {
                    if !self.stack.contains(pred_id) {
                        let ok = self
                            .invoke(*pred_id, std::slice::from_ref(val), pc, None)?
                            .scalar()?;
                        self.require(pc, ok, format!("struct invariant {display}"));
                    }
                }
            }
        }
        Ok(())
    }

    fn read_span_elem(
        &mut self,
        backing_id: usize,
        offset: Term,
        idx: Term,
        len: Term,
        pc: Term,
    ) -> Result<SymVal> {
        let i32_sort = Sort::Bits(32, true);
        let zero = self.g.lit(i32_sort, 0);
        let ge_zero = self.g.app(Sort::Bool, "bvsge", &[idx, zero]);
        let lt_len = self.g.app(Sort::Bool, "bvslt", &[idx, len]);
        let in_bounds = self.g.and(ge_zero, lt_len);
        self.require(pc, in_bounds, "span index in bounds");

        let abs_idx = self.g.app(i32_sort, "bvadd", &[offset, idx]);
        let elem_ty = self.span_backings[backing_id].elem_ty.clone();
        let zero_init = self.span_backings[backing_id].zero_init;
        let read_no = self.span_backings[backing_id].raw_reads.len();
        let name = format!("{}[#{read_no}]", self.span_backings[backing_id].name);

        let mut base = if zero_init {
            self.zero_val(&elem_ty)?
        } else {
            let (fresh, _) = self.fresh_input(&elem_ty, &name)?;
            let prior_reads = self.span_backings[backing_id].raw_reads.clone();
            let mut cur = fresh;
            for (prev_idx, prev_val) in prior_reads.iter().rev() {
                let same = self.g.eq(abs_idx, *prev_idx);
                cur = self.ite_val(same, prev_val, &cur)?;
            }
            self.span_backings[backing_id]
                .raw_reads
                .push((abs_idx, cur.clone()));
            cur
        };

        let writes = self.span_backings[backing_id].writes.clone();
        for (w_pc, w_idx, w_val) in &writes {
            let same = self.g.eq(abs_idx, *w_idx);
            let hit = self.g.and(*w_pc, same);
            base = self.ite_val(hit, w_val, &base)?;
        }
        Ok(base)
    }

    fn write_span_elem(
        &mut self,
        backing_id: usize,
        offset: Term,
        idx: Term,
        len: Term,
        val: SymVal,
        pc: Term,
    ) -> Result<()> {
        ensure!(
            !self.in_loop,
            "mutable Span<T> element writes inside loops are unsupported in proof mode"
        );
        let i32_sort = Sort::Bits(32, true);
        let zero = self.g.lit(i32_sort, 0);
        let ge_zero = self.g.app(Sort::Bool, "bvsge", &[idx, zero]);
        let lt_len = self.g.app(Sort::Bool, "bvslt", &[idx, len]);
        let in_bounds = self.g.and(ge_zero, lt_len);
        self.require(pc, in_bounds, "span index in bounds");
        let abs_idx = self.g.app(i32_sort, "bvadd", &[offset, idx]);
        self.span_backings[backing_id]
            .writes
            .push((pc, abs_idx, val));
        Ok(())
    }

    fn slice_span(
        &mut self,
        view: SymVal,
        start: Term,
        len_opt: Option<Term>,
        out_ty: &Type,
        pc: Term,
    ) -> Result<SymVal> {
        let SymVal::Span {
            backing_id,
            offset,
            len,
            ..
        } = view
        else {
            bail!("expected Span<T> or ReadOnlySpan<T> receiver for Slice");
        };
        let elem_ty = out_ty
            .view_element()
            .context("expected concrete Span<T> element type")?;
        let i32_sort = Sort::Bits(32, true);
        let i64_sort = Sort::Bits(64, true);
        let zero32 = self.g.lit(i32_sort, 0);
        match len_opt {
            None => {
                let ge0 = self.g.app(Sort::Bool, "bvsge", &[start, zero32]);
                let le_len = self.g.app(Sort::Bool, "bvsle", &[start, len]);
                let ok = self.g.and(ge0, le_len);
                self.require(pc, ok, "span slice start in bounds");
                let new_off = self.g.app(i32_sort, "bvadd", &[offset, start]);
                let new_len = self.g.app(i32_sort, "bvsub", &[len, start]);
                Ok(SymVal::Span {
                    backing_id,
                    elem_ty,
                    offset: new_off,
                    len: new_len,
                })
            }
            Some(slice_len) => {
                let start_ge0 = self.g.app(Sort::Bool, "bvsge", &[start, zero32]);
                let len_ge0 = self.g.app(Sort::Bool, "bvsge", &[slice_len, zero32]);
                let s64 = self.g.cast(start, i64_sort, true);
                let l64 = self.g.cast(slice_len, i64_sort, true);
                let cap64 = self.g.cast(len, i64_sort, true);
                let end64 = self.g.app(i64_sort, "bvadd", &[s64, l64]);
                let end_ok = self.g.app(Sort::Bool, "bvsle", &[end64, cap64]);
                let both_nonneg = self.g.and(start_ge0, len_ge0);
                let ok = self.g.and(both_nonneg, end_ok);
                self.require(pc, ok, "span slice range in bounds");
                let new_off = self.g.app(i32_sort, "bvadd", &[offset, start]);
                Ok(SymVal::Span {
                    backing_id,
                    elem_ty,
                    offset: new_off,
                    len: slice_len,
                })
            }
        }
    }

    fn invoke(
        &mut self,
        id: usize,
        args: &[SymVal],
        pc: Term,
        caller: Option<&mut State>,
    ) -> Result<SymVal> {
        ensure!(
            self.stack.len() < 32 && !self.stack.contains(&id),
            "recursive or excessively deep proof call"
        );
        let line = self.line;
        self.stack.push(id);
        let specs = self.specs;
        if let Some(spec) = specs.iter().find(|s| s.id == id) {
            for pred in spec.of(K::Requires) {
                let prop = self.invoke(pred, args, pc, None)?.scalar()?;
                self.require(pc, prop, format!("callee precondition {}", self.name(pred)));
            }
        }
        let result = self
            .body(id, args, pc, caller)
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

    fn body(
        &mut self,
        id: usize,
        args: &[SymVal],
        pc: Term,
        caller: Option<&mut State>,
    ) -> Result<SymVal> {
        self.tick()?;
        self.paths
            .entry(id)
            .and_modify(|seen| *seen = self.g.or(*seen, pc))
            .or_insert(pc);
        let f = &self.program.functions[id];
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
        for (i, val) in args.iter().enumerate() {
            ensure!(
                self.matches_type(val, &f.locals[i])?,
                "argument {} has the wrong type for {}",
                i + 1,
                self.name(id)
            );
            s.locals[i] = Some(val.clone());
        }
        let mut returns = vec![];
        self.stmt(&mut s, caller, &f.body, &mut returns)?;
        if f.ret == Type::Void {
            return Ok(SymVal::Void);
        }
        ensure!(!returns.is_empty(), "{} has no return", self.name(id));
        let ended = self.g.not(s.pc);
        self.require(pc, ended, format!("no fallthrough in {}", self.name(id)));
        let mut result = self.zero_val(&f.ret)?;
        for (path, value, line) in returns {
            ensure!(
                self.matches_type(&value, &f.ret)?,
                "unsupported return conversion"
            );
            if self.stack.len() == 1 {
                self.line = line;
                self.require_type_invariants(&f.ret, &value, path)?;
                let mut actual = args.to_vec();
                actual.push(value.clone());
                for pred in self.root.of(K::Ensures) {
                    let prop = self.invoke(pred, &actual, path, None)?.scalar()?;
                    self.require(path, prop, format!("postcondition {}", self.name(pred)));
                }
            }
            result = self.ite_val(path, &value, &result)?;
        }
        Ok(result)
    }

    fn merge_states(&mut self, cond: Term, s: &mut State, other: State) -> Result<()> {
        s.pc = self.g.or(s.pc, other.pc);
        for (slot, b) in s.locals.iter_mut().zip(other.locals) {
            *slot = match (slot.take(), b) {
                (Some(a), Some(b)) => Some(self.ite_val(cond, &a, &b)?),
                _ => None,
            };
        }
        Ok(())
    }

    fn stmt(
        &mut self,
        s: &mut State,
        mut caller: Option<&mut State>,
        stmt: &Stmt,
        returns: &mut Vec<(Term, SymVal, usize)>,
    ) -> Result<()> {
        self.tick()?;
        match stmt {
            Stmt::Located(line, b) => {
                self.line = *line;
                self.stmt(s, caller, b, returns)
                    .with_context(|| format!("line {line}"))?;
            }
            Stmt::Block(items) => {
                for item in items {
                    self.stmt(s, caller.as_deref_mut(), item, returns)?;
                }
            }
            Stmt::Expr(expr) => self.effect(s, caller, expr)?,
            Stmt::If(test, yes, no) => {
                let cond = self.expr(s, caller.as_deref_mut(), s.pc, test)?.scalar()?;
                let mut other = s.clone();
                let neg = self.g.not(cond);
                other.pc = self.g.and(s.pc, neg);
                s.pc = self.g.and(s.pc, cond);
                let mut caller_other = caller.as_deref().cloned();
                self.stmt(s, caller.as_deref_mut(), yes, returns)?;
                if let Some(no) = no {
                    self.stmt(&mut other, caller_other.as_mut(), no, returns)?;
                }
                self.merge_states(cond, s, other)?;
                if let (Some(c_main), Some(c_alt)) = (caller, caller_other) {
                    self.merge_states(cond, c_main, c_alt)?;
                }
            }
            Stmt::Return(None) => {
                ensure!(
                    !self.in_loop || self.stack.len() > 1,
                    "early return in loop"
                );
                returns.push((s.pc, SymVal::Void, self.line));
                s.pc = self.g.lit(Sort::Bool, 0);
            }
            Stmt::Return(Some(x)) => {
                ensure!(
                    !self.in_loop || self.stack.len() > 1,
                    "early return in loop"
                );
                let value = self.expr(s, caller, s.pc, x)?;
                returns.push((s.pc, value, self.line));
                s.pc = self.g.lit(Sort::Bool, 0);
            }
            Stmt::While(cond, body) => self.induction(s, cond, body, None)?,
            Stmt::For(init, Some(cond), step, body) => {
                if let Some(init) = init {
                    self.stmt(s, caller, init, returns)?;
                }
                self.induction(s, cond, body, step.as_ref())?;
            }
            _ => bail!("unsupported statement in proof"),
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
            .filter_map(|(i, t)| t.as_ref().map(|_| i))
            .collect();
        let values = |state: &State| {
            slots
                .iter()
                .map(|&i| state.load(i))
                .collect::<Result<Vec<_>>>()
        };
        let base = self.invoke(inv, &values(s)?, s.pc, None)?.scalar()?;
        self.require(s.pc, base, "loop invariant at entry");
        let f = &self.program.functions[self.root.id];
        let count = f.param_count;
        let mut head_valid = self.g.lit(Sort::Bool, 1);
        for &i in slots.iter().filter(|&&i| i >= count) {
            let ty = f.locals[i].clone();
            let (fresh, valid) = self.fresh_input(&ty, &format!("head[{i}]"))?;
            let inv_ok = self.eval_type_invariants(&ty, &fresh, s.pc)?;
            head_valid = self.g.and(head_valid, valid);
            head_valid = self.g.and(head_valid, inv_ok);
            s.locals[i] = Some(fresh);
        }
        let head = values(s)?;
        let hypothesis = self.invoke(inv, &head, s.pc, None)?.scalar()?;
        let active = self.g.and(s.pc, head_valid);
        let active = self.g.and(active, hypothesis);
        let mut test_state = s.clone();
        test_state.pc = active;
        let test = self.expr(&mut test_state, None, active, cond)?.scalar()?;
        let mut next = test_state.clone();
        next.pc = self.g.and(active, test);
        let done = self.g.not(test);
        s.pc = self.g.and(active, done);
        let before = self.invoke(dec, &head, next.pc, None)?.scalar()?;
        let sort = self.g.sort(before);
        let (_, signed) = sort.bits()?;
        if signed {
            let zero = self.g.lit(sort, 0);
            let valid = self.g.app(Sort::Bool, "bvsge", &[before, zero]);
            self.require(next.pc, valid, "loop measure nonnegative");
        }
        self.in_loop = true;
        self.stmt(&mut next, None, body, &mut vec![])?;
        if let Some(step) = step {
            self.effect(&mut next, None, step)?;
        }
        self.in_loop = false;
        self.line = head_line;
        let updated = values(&next)?;
        let preserved = self.invoke(inv, &updated, next.pc, None)?.scalar()?;
        self.require(next.pc, preserved, "loop invariant preserved");
        let after = self.invoke(dec, &updated, next.pc, None)?.scalar()?;
        let less = self.g.app(
            Sort::Bool,
            if signed { "bvslt" } else { "bvult" },
            &[after, before],
        );
        self.require(next.pc, less, "loop measure strictly decreases");
        Ok(())
    }

    fn extract_lvalue_path(target: &Expr) -> Option<(bool, usize, Vec<usize>)> {
        let mut fields = Vec::new();
        let mut cur = target;
        while let E::Field(base, idx) = &cur.kind {
            fields.push(*idx);
            cur = base;
        }
        fields.reverse();
        match &cur.kind {
            E::Load(slot) => Some((false, *slot, fields)),
            E::Deref(inner) => {
                if let E::Load(slot) = inner.kind {
                    Some((true, slot, fields))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn read_path(val: &SymVal, path: &[usize]) -> Result<SymVal> {
        let mut cur = val;
        for &idx in path {
            let SymVal::Struct { fields, .. } = cur else {
                bail!("expected struct value in field path");
            };
            cur = fields.get(idx).context("field index out of bounds")?;
        }
        Ok(cur.clone())
    }

    fn write_path(root: &SymVal, path: &[usize], leaf: SymVal) -> Result<SymVal> {
        if path.is_empty() {
            return Ok(leaf);
        }
        let SymVal::Struct { name, fields } = root else {
            bail!("expected struct value in field update");
        };
        let mut updated = fields.clone();
        let idx = path[0];
        ensure!(idx < updated.len(), "field index out of bounds");
        updated[idx] = Self::write_path(&updated[idx], &path[1..], leaf)?;
        Ok(SymVal::Struct {
            name: name.clone(),
            fields: updated,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_assign(
        &mut self,
        s: &mut State,
        mut caller: Option<&mut State>,
        pc: Term,
        target: &Expr,
        op: Option<&str>,
        value: &Expr,
        postfix: bool,
    ) -> Result<SymVal> {
        if let E::Index(view_expr, idx_expr) = &target.kind
            && view_expr.ty.writable_view()
        {
            let view = self.expr(s, caller.as_deref_mut(), pc, view_expr)?;
            let idx = self
                .expr(s, caller.as_deref_mut(), pc, idx_expr)?
                .scalar()?;
            let rhs = self.expr(s, caller, pc, value)?;
            let SymVal::Span {
                backing_id,
                offset,
                len,
                ..
            } = view
            else {
                bail!("expected writable Span<T> target");
            };
            let prev = if op.is_some() || postfix {
                Some(self.read_span_elem(backing_id, offset, idx, len, pc)?)
            } else {
                None
            };
            let new_val = match op {
                Some(op) => SymVal::Scalar(self.binary(
                    pc,
                    op,
                    prev.as_ref().unwrap().scalar()?,
                    rhs.scalar()?,
                )?),
                None => rhs,
            };
            ensure!(
                self.matches_type(&new_val, &target.ty)?,
                "unsupported span element conversion"
            );
            self.write_span_elem(backing_id, offset, idx, len, new_val.clone(), pc)?;
            return Ok(if postfix { prev.unwrap() } else { new_val });
        }

        let Some((via_deref, slot, field_path)) = Self::extract_lvalue_path(target) else {
            bail!("only local, struct field, and writable Span<T> assignments are supported")
        };

        if !via_deref && self.in_loop && self.stack.len() == 1 {
            ensure!(
                slot >= self.program.functions[self.root.id].param_count,
                "loop must not change method parameters"
            );
        }

        let rhs = self.expr(s, caller.as_deref_mut(), pc, value)?;
        if via_deref {
            let SymVal::CallerSlot(caller_slot) = s.load(slot)? else {
                bail!("unsupported pointer/ref dereference assignment in proof");
            };
            let caller_state = caller.context("missing caller frame for ref assignment")?;
            let current_root = match &caller_state.locals[caller_slot] {
                Some(v) => v.clone(),
                None => bail!("uninitialized caller slot {caller_slot}"),
            };
            let old_leaf = if op.is_some() || postfix {
                Some(Self::read_path(&current_root, &field_path)?)
            } else {
                None
            };
            let new_leaf = match op {
                Some(op) => SymVal::Scalar(self.binary(
                    pc,
                    op,
                    old_leaf.as_ref().unwrap().scalar()?,
                    rhs.scalar()?,
                )?),
                None => rhs,
            };
            ensure!(
                self.matches_type(&new_leaf, &target.ty)?,
                "unsupported field conversion"
            );
            let next_root = Self::write_path(&current_root, &field_path, new_leaf.clone())?;
            let guarded_root = self.ite_val(pc, &next_root, &current_root)?;
            caller_state.locals[caller_slot] = Some(guarded_root);
            return Ok(if postfix { old_leaf.unwrap() } else { new_leaf });
        }

        if field_path.is_empty() {
            let prev = s.locals[slot].clone();
            let new_val = match op {
                Some(op) => {
                    let cur = prev
                        .as_ref()
                        .with_context(|| format!("local {slot} is not definitely initialized"))?;
                    SymVal::Scalar(self.binary(pc, op, cur.scalar()?, rhs.scalar()?)?)
                }
                None => rhs,
            };
            ensure!(
                self.matches_type(&new_val, &target.ty)?,
                "unsupported local conversion"
            );
            let stored = if let Some(old) = &prev {
                self.ite_val(pc, &new_val, old)?
            } else {
                new_val.clone()
            };
            s.locals[slot] = Some(stored);
            Ok(if postfix {
                prev.context("uninitialized postfix operand")?
            } else {
                new_val
            })
        } else {
            let current_root = s.load(slot)?;
            let old_leaf = if op.is_some() || postfix {
                Some(Self::read_path(&current_root, &field_path)?)
            } else {
                None
            };
            let new_leaf = match op {
                Some(op) => SymVal::Scalar(self.binary(
                    pc,
                    op,
                    old_leaf.as_ref().unwrap().scalar()?,
                    rhs.scalar()?,
                )?),
                None => rhs,
            };
            ensure!(
                self.matches_type(&new_leaf, &target.ty)?,
                "unsupported struct field conversion"
            );
            let next_root = Self::write_path(&current_root, &field_path, new_leaf.clone())?;
            let guarded_root = self.ite_val(pc, &next_root, &current_root)?;
            s.locals[slot] = Some(guarded_root);
            Ok(if postfix { old_leaf.unwrap() } else { new_leaf })
        }
    }

    fn effect(&mut self, s: &mut State, mut caller: Option<&mut State>, x: &Expr) -> Result<()> {
        if let E::Sequence(a, b) = &x.kind {
            self.effect(s, caller.as_deref_mut(), a)?;
            return self.effect(s, caller, b);
        }
        if let E::Assign {
            target,
            op,
            value,
            postfix,
        } = &x.kind
        {
            let pc = s.pc;
            let _ = self.apply_assign(s, caller, pc, target, op.as_deref(), value, *postfix)?;
        } else {
            let pc = s.pc;
            let _ = self.expr(s, caller, pc, x)?;
        }
        Ok(())
    }

    fn expr(
        &mut self,
        s: &mut State,
        mut caller: Option<&mut State>,
        pc: Term,
        x: &Expr,
    ) -> Result<SymVal> {
        self.tick()?;
        let value = match &x.kind {
            E::Const(n) => {
                let ty = Sort::of(&x.ty)?;
                SymVal::Scalar(self.g.lit(ty, *n as u64))
            }
            E::Load(i) => s.load(*i)?,
            E::Borrow(inner) => match &inner.kind {
                E::Load(slot) => SymVal::CallerSlot(*slot),
                E::Deref(ptr_expr) => {
                    if let E::Load(slot) = ptr_expr.kind {
                        s.load(slot)?
                    } else {
                        bail!("unsupported borrow target in proof")
                    }
                }
                _ => bail!("unsupported borrow target in proof"),
            },
            E::Deref(inner) => {
                let E::Load(slot) = inner.kind else {
                    bail!("unsupported dereference in proof");
                };
                let SymVal::CallerSlot(caller_slot) = s.load(slot)? else {
                    bail!("expected caller slot reference in dereference");
                };
                let caller_state = caller
                    .as_deref()
                    .context("missing caller frame for dereference")?;
                caller_state.load(caller_slot)?
            }
            E::Sequence(a, b) => {
                let saved_pc = s.pc;
                s.pc = pc;
                self.effect(s, caller.as_deref_mut(), a)?;
                s.pc = saved_pc;
                self.expr(s, caller, pc, b)?
            }
            E::Assign {
                target,
                op,
                value,
                postfix,
            } => self.apply_assign(s, caller, pc, target, op.as_deref(), value, *postfix)?,
            E::Struct(base, updates) => {
                let mut cur = match base {
                    Some(b) => self.expr(s, caller.as_deref_mut(), pc, b)?,
                    None => self.zero_val(&x.ty)?,
                };
                for (field_idx, fexpr) in updates {
                    let fval = self.expr(s, caller.as_deref_mut(), pc, fexpr)?;
                    cur = Self::write_path(&cur, &[*field_idx], fval)?;
                }
                cur
            }
            E::Field(base, idx) => {
                let base_val = self.expr(s, caller, pc, base)?;
                match base_val {
                    SymVal::Span { len, .. } if *idx == 2 => SymVal::Scalar(len),
                    SymVal::Struct { mut fields, .. } => {
                        ensure!(*idx < fields.len(), "struct field index out of bounds");
                        fields.swap_remove(*idx)
                    }
                    _ => bail!("unsupported field projection in proof"),
                }
            }
            E::Index(view_expr, idx_expr) if view_expr.ty.span_view() => {
                let view = self.expr(s, caller.as_deref_mut(), pc, view_expr)?;
                let idx = self.expr(s, caller, pc, idx_expr)?.scalar()?;
                let SymVal::Span {
                    backing_id,
                    offset,
                    len,
                    ..
                } = view
                else {
                    bail!("expected Span<T> or ReadOnlySpan<T> value in index expression");
                };
                self.read_span_elem(backing_id, offset, idx, len, pc)?
            }
            E::Builtin(Builtin::ViewCast, args) if args.len() == 1 => {
                let inner = self.expr(s, caller, pc, &args[0])?;
                let SymVal::Span {
                    backing_id,
                    offset,
                    len,
                    ..
                } = inner
                else {
                    bail!("expected Span<T> in ViewCast");
                };
                let elem_ty =
                    x.ty.view_element()
                        .context("expected concrete Span<T> target type in ViewCast")?;
                SymVal::Span {
                    backing_id,
                    elem_ty,
                    offset,
                    len,
                }
            }
            E::Builtin(Builtin::StackBytes(count), args) if args.is_empty() && x.ty.span_view() => {
                let elem_ty =
                    x.ty.view_element()
                        .context("expected concrete Span<T> type in stackalloc")?;
                let _ = self.zero_val(&elem_ty)?;
                let backing_id = self.span_backings.len();
                self.span_backings.push(SpanBacking {
                    name: format!("stackalloc#{backing_id}"),
                    elem_ty: elem_ty.clone(),
                    zero_init: true,
                    raw_reads: Vec::new(),
                    writes: Vec::new(),
                });
                let i32_sort = Sort::Bits(32, true);
                SymVal::Span {
                    backing_id,
                    elem_ty,
                    offset: self.g.lit(i32_sort, 0),
                    len: self.g.lit(i32_sort, u64::from(*count)),
                }
            }
            E::Builtin(Builtin::DefaultValue, _) => self.zero_val(&x.ty)?,
            E::Builtin(Builtin::Equal, args) if args.len() == 2 => {
                let left = self.expr(s, caller.as_deref_mut(), pc, &args[0])?;
                let right = self.expr(s, caller, pc, &args[1])?;
                SymVal::Scalar(self.equal_val(&left, &right)?)
            }
            E::Unary(op, arg) => {
                let ty = Sort::of(&x.ty)?;
                let a = self.expr(s, caller, pc, arg)?.scalar()?;
                SymVal::Scalar(match op.as_str() {
                    "!" => self.g.not(a),
                    "~" => self.g.app(ty, "bvnot", &[a]),
                    "-" | "checked-" => {
                        let zero = self.g.lit(ty, 0);
                        self.binary(pc, op, zero, a)?
                    }
                    _ => bail!("unsupported unary operator {op}"),
                })
            }
            E::Widen(arg) => {
                let ty = Sort::of(&x.ty)?;
                let a = self.expr(s, caller, pc, arg)?.scalar()?;
                SymVal::Scalar(self.convert(pc, a, ty, false)?)
            }
            E::Builtin(b @ (Builtin::NumericCast | Builtin::CheckedNumericCast), args)
                if args.len() == 1 =>
            {
                let ty = Sort::of(&x.ty)?;
                let a = self.expr(s, caller, pc, &args[0])?.scalar()?;
                SymVal::Scalar(self.convert(pc, a, ty, matches!(b, Builtin::CheckedNumericCast))?)
            }
            E::Binary(op, a, b) => {
                let left_val = self.expr(s, caller.as_deref_mut(), pc, a)?;
                if matches!(op.as_str(), "==" | "!=") && matches!(left_val, SymVal::Struct { .. }) {
                    let right_val = self.expr(s, caller, pc, b)?;
                    let eq = self.equal_val(&left_val, &right_val)?;
                    SymVal::Scalar(if op == "==" { eq } else { self.g.not(eq) })
                } else {
                    let left = left_val.scalar()?;
                    let path = match op.as_str() {
                        "&&" => self.g.and(pc, left),
                        "||" => {
                            let skip = self.g.not(left);
                            self.g.and(pc, skip)
                        }
                        _ => pc,
                    };
                    let right = self.expr(s, caller, path, b)?.scalar()?;
                    SymVal::Scalar(self.binary(pc, op, left, right)?)
                }
            }
            E::Choice(test, a, Some(b))
                if matches!(b.kind, E::Builtin(Builtin::UnreachableValue, _)) =>
            {
                let _ = self.expr(s, caller.as_deref_mut(), pc, test)?;
                self.expr(s, caller, pc, a)?
            }
            E::Choice(test, a, Some(b)) => {
                let cond = self.expr(s, caller.as_deref_mut(), pc, test)?.scalar()?;
                let yes = self.g.and(pc, cond);
                let neg = self.g.not(cond);
                let no = self.g.and(pc, neg);
                let mut other = s.clone();
                let mut caller_other = caller.as_deref().cloned();
                let av = self.expr(s, caller.as_deref_mut(), yes, a)?;
                let bv = self.expr(&mut other, caller_other.as_mut(), no, b)?;
                self.merge_states(cond, s, other)?;
                if let (Some(c_main), Some(c_alt)) = (caller, caller_other) {
                    self.merge_states(cond, c_main, c_alt)?;
                }
                self.ite_val(cond, &av, &bv)?
            }
            E::Call(id, args) => {
                let callee_name = self.name(*id).to_owned();
                if callee_name == "System.#ByteViewOps.Tail" && args.len() == 2 {
                    let view = self.expr(s, caller.as_deref_mut(), pc, &args[0])?;
                    let start = self.expr(s, caller, pc, &args[1])?.scalar()?;
                    return self.slice_span(view, start, None, &x.ty, pc);
                }
                if callee_name == "System.#ByteViewOps.Range" && args.len() == 3 {
                    let view = self.expr(s, caller.as_deref_mut(), pc, &args[0])?;
                    let start = self
                        .expr(s, caller.as_deref_mut(), pc, &args[1])?
                        .scalar()?;
                    let len = self.expr(s, caller, pc, &args[2])?.scalar()?;
                    return self.slice_span(view, start, Some(len), &x.ty, pc);
                }
                let mut actual = Vec::with_capacity(args.len());
                let mut pass_caller_frame = false;
                for arg in args {
                    let val = self.expr(s, caller.as_deref_mut(), pc, arg)?;
                    if matches!(val, SymVal::CallerSlot(_)) {
                        pass_caller_frame = true;
                    }
                    actual.push(val);
                }
                let f_param_tys: Vec<Type> = self.program.functions[*id].locals
                    [..self.program.functions[*id].param_count]
                    .to_vec();
                for (pty, aval) in f_param_tys.iter().zip(&actual) {
                    self.require_type_invariants(pty, aval, pc)?;
                }
                if pass_caller_frame {
                    // Check if any CallerSlot actually points into *our* caller vs `s`:
                    // `E::Borrow(E::Load(slot))` creates `CallerSlot(slot)` into `s` unless `s.locals[slot]` was itself a `CallerSlot` forwarded by `E::Borrow(E::Deref(E::Load(0)))`.
                    let forwarded = args.iter().any(|a| {
                        matches!(
                            &a.kind,
                            E::Borrow(inner) if matches!(inner.kind, E::Deref(_))
                        )
                    });
                    if forwarded {
                        self.invoke(*id, &actual, pc, caller)?
                    } else {
                        self.invoke(*id, &actual, pc, Some(s))?
                    }
                } else {
                    self.invoke(*id, &actual, pc, None)?
                }
            }
            _ => bail!("unsupported expression in proof"),
        };
        ensure!(
            self.matches_type(&value, &x.ty)?,
            "unsupported implicit conversion in proof"
        );
        Ok(value)
    }
}
