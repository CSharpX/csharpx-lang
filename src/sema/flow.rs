//! Definite assignment and linear [MustDispose] RAII ownership checking in typed HIR.
use crate::{
    ast::{Loc, Method, Type},
    hir::{Builtin, Expr, ExprKind as E, Function, Stmt as S},
};
use anyhow::{Result, bail, ensure};
use std::collections::{BTreeMap, BTreeSet, HashSet};

// One flag per local slot. Each declaration has a unique slot, including
// declarations nested in loops. None denotes an unreachable control edge.
type State = Vec<bool>;
type Edge = Option<State>;

fn join(into: &mut Edge, edge: Edge) {
    if let Some(other) = edge {
        match into {
            None => *into = Some(other),
            Some(state) => {
                for (slot, assigned) in state.iter_mut().zip(other) {
                    *slot &= assigned;
                }
            }
        }
    }
}

#[derive(Default)]
struct Exits {
    next: Edge,
    returns: Edge,
    breaks: Edge,
    continues: Edge,
}

impl Exits {
    fn merge(&mut self, other: Self) {
        join(&mut self.next, other.next);
        join(&mut self.returns, other.returns);
        join(&mut self.breaks, other.breaks);
        join(&mut self.continues, other.continues);
    }
}

struct Flow<'a> {
    names: Vec<&'a str>,
    loc: Loc,
}

pub(super) fn check(
    function: &Function,
    method: &Method,
    tracked: &[(usize, Loc, String)],
) -> Result<()> {
    let mut state = vec![true; function.locals.len()];
    let mut names = vec![""; function.locals.len()];
    for (slot, _, name) in tracked {
        state[*slot] = false;
        names[*slot] = name;
    }
    let mut flow = Flow {
        names,
        loc: method.loc.clone(),
    };
    let mut exits = flow.stmt(&function.body, state)?;
    ensure!(
        method.external || method.result() == &Type::Void || exits.next.is_none(),
        "{}: error CSXX2004: not all paths in '{}' return a value",
        method.loc,
        method.name
    );
    join(&mut exits.returns, exits.next);
    if let Some(assigned) = exits.returns {
        for (slot, loc, name) in tracked {
            ensure!(
                *slot >= function.param_count || assigned[*slot],
                "{loc}: error CSXX2021: out parameter '{name}' must be assigned before returning"
            );
        }
    }
    Ok(())
}

impl Flow<'_> {
    fn stmt(&mut self, stmt: &S, mut state: State) -> Result<Exits> {
        let mut result = Exits::default();
        match stmt {
            S::Located(line, child) => {
                let old = (self.loc.line, self.loc.column);
                self.loc.line = *line;
                self.loc.column = 1;
                result = self.stmt(child, state)?;
                (self.loc.line, self.loc.column) = old;
            }
            S::Block(body) => {
                result.next = Some(state);
                for child in body {
                    let Some(next) = result.next.take() else {
                        break;
                    };
                    result.merge(self.stmt(child, next)?);
                }
            }
            S::Expr(value) => {
                self.value(value, &mut state)?;
                result.next = Some(state);
            }
            S::Return(value) => {
                if let Some(value) = value {
                    self.value(value, &mut state)?;
                }
                result.returns = Some(state);
            }
            S::Throw(value) => self.value(value, &mut state)?,
            S::Break => result.breaks = Some(state),
            S::Continue => result.continues = Some(state),
            S::Unreachable => {}
            S::TypeSwitch { receiver, cases } => {
                self.value(receiver, &mut state)?;
                for (_, body) in cases {
                    result.merge(self.stmt(body, state.clone())?);
                }
            }
            S::If(cond, yes, no) => {
                let (when_true, when_false) = self.condition(cond, state)?;
                if let Some(input) = when_true {
                    result = self.stmt(yes, input)?;
                }
                if let Some(input) = when_false {
                    if let Some(no) = no {
                        result.merge(self.stmt(no, input)?);
                    } else {
                        join(&mut result.next, Some(input));
                    }
                }
            }
            S::Do(cond, body) => {
                let exits = self.stmt(body, state)?;
                let mut test = exits.next;
                join(&mut test, exits.continues);
                result.next = exits.breaks;
                if let Some(input) = test {
                    let (_, done) = self.condition(cond, input)?;
                    join(&mut result.next, done);
                }
                result.returns = exits.returns;
            }
            S::While(cond, body) => result = self.loop_body(state, Some(cond), None, body)?,
            S::For(init, cond, update, body) => {
                if let Some(init) = init {
                    result = self.stmt(init, state)?;
                } else {
                    result.next = Some(state);
                }
                if let Some(input) = result.next.take() {
                    result.merge(self.loop_body(input, cond.as_ref(), update.as_ref(), body)?);
                }
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                result = self.stmt(body, state.clone())?;
                // A fault can occur before the first assignment in the try.
                for catch in catches {
                    result.merge(self.stmt(&catch.body, state.clone())?);
                }
                if let Some(block) = finally {
                    // Check the finally block even on exceptional paths. Its
                    // guaranteed writes apply to every outgoing edge. A block
                    // that cannot complete normally cancels those edges.
                    let Some(writes) = self.stmt(block, state)?.next else {
                        return Ok(Exits::default());
                    };
                    for path in [
                        &mut result.next,
                        &mut result.returns,
                        &mut result.breaks,
                        &mut result.continues,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        for (slot, write) in path.iter_mut().zip(&writes) {
                            *slot |= *write;
                        }
                    }
                }
            }
        }
        Ok(result)
    }

    fn loop_body(
        &mut self,
        input: State,
        cond: Option<&Expr>,
        update: Option<&Expr>,
        body: &S,
    ) -> Result<Exits> {
        // Assignments only add facts. The first iteration has the fewest
        // guarantees, and only a false condition or a break can reach the exit.
        let (enter, mut next) = match cond {
            Some(cond) => self.condition(cond, input)?,
            None => (Some(input), None),
        };
        let mut result = Exits::default();
        if let Some(input) = enter {
            let mut inner = self.stmt(body, input)?;
            join(&mut next, inner.breaks);
            result.returns = inner.returns;
            if let Some(update) = update {
                join(&mut inner.next, inner.continues);
                if let Some(mut state) = inner.next {
                    self.value(update, &mut state)?;
                }
            }
        }
        result.next = next;
        Ok(result)
    }

    // Track distinct true and false edges until a condition is used as a
    // value. In "flag && Parse(out x)" only the true edge guarantees x.
    fn condition(&self, expr: &Expr, mut input: State) -> Result<(Edge, Edge)> {
        match &expr.kind {
            E::Sequence(init, result) => {
                self.value(init, &mut input)?;
                self.condition(result, input)
            }
            E::Choice(test, yes, Some(no)) => {
                let (a, b) = self.condition(test, input)?;
                let mut paths = (None, None);
                if let Some(s) = a {
                    let (t, f) = self.condition(yes, s)?;
                    join(&mut paths.0, t);
                    join(&mut paths.1, f);
                }
                if !matches!(no.kind, E::Builtin(Builtin::UnreachableValue, _))
                    && let Some(s) = b
                {
                    let (t, f) = self.condition(no, s)?;
                    join(&mut paths.0, t);
                    join(&mut paths.1, f);
                }
                Ok(paths)
            }
            E::Const(0) => Ok((None, Some(input))),
            E::Const(_) => Ok((Some(input), None)),
            E::Unary(op, inner) if op == "!" => {
                let (yes, no) = self.condition(inner, input)?;
                Ok((no, yes))
            }
            E::Binary(op, left, right)
                if matches!(op.as_str(), "==" | "!=")
                    && left.ty == Type::Bool
                    && right.ty == Type::Bool =>
            {
                // Comparing to a constant bool preserves or reverses the
                // conditional assignment facts of the other operand.
                let (inner, expected) = match (&left.kind, &right.kind) {
                    (E::Const(n), _) => (right, *n != 0),
                    (_, E::Const(n)) => (left, *n != 0),
                    _ => {
                        self.value(expr, &mut input)?;
                        return Ok((Some(input.clone()), Some(input)));
                    }
                };
                let (yes, no) = self.condition(inner, input)?;
                if expected == (op == "==") {
                    Ok((yes, no))
                } else {
                    Ok((no, yes))
                }
            }
            E::Binary(op, left, right) if op == "&&" || op == "||" => {
                let (mut yes, mut no) = self.condition(left, input)?;
                let test = if op == "&&" { yes.take() } else { no.take() };
                if let Some(test) = test {
                    let (right_yes, right_no) = self.condition(right, test)?;
                    join(&mut yes, right_yes);
                    join(&mut no, right_no);
                }
                Ok((yes, no))
            }
            _ => {
                self.value(expr, &mut input)?;
                Ok((Some(input.clone()), Some(input)))
            }
        }
    }

    fn read(&self, slot: usize, state: &State) -> Result<()> {
        ensure!(
            state[slot],
            "{}: error CSXX2021: use of unassigned variable '{}'",
            self.loc,
            self.names[slot]
        );
        Ok(())
    }

    // Evaluating a destination still reads its receiver and any subscripts.
    // A by-reference parameter's destination is a dereference of its slot.
    fn destination(&self, target: &Expr, state: &mut State) -> Result<Option<usize>> {
        match &target.kind {
            E::Load(slot) => return Ok(Some(*slot)),
            E::Deref(ptr) if matches!(ptr.ty, Type::ByRef(..)) => match &ptr.kind {
                E::Load(slot) => return Ok(Some(*slot)),
                E::Borrow(inner) => return self.destination(inner, state),
                _ => {}
            },
            _ => {}
        }
        self.value(target, state)?;
        Ok(None)
    }

    fn arguments(&self, args: &[Expr], state: &mut State) -> Result<()> {
        let mut writes = vec![];
        for arg in args {
            if let E::Borrow(target) = &arg.kind
                && matches!(arg.ty, Type::ByRef(_, true))
            {
                // (cell = new #Cell<T>()).Value is the synthesized
                // destination of a captured out declaration. Allocation
                // alone does not make the source variable readable.
                if let E::ObjectField(owner, 0) = &target.kind
                    && matches!(&owner.ty, Type::Class(n) if n.starts_with("#Cell<") || owner.ty.shared_cell())
                    && let E::Assign {
                        target: dest,
                        value,
                        op: None,
                        ..
                    } = &owner.kind
                    && let E::Load(slot) = dest.kind
                    && matches!(value.kind, E::NewObject { .. })
                {
                    self.value(value, state)?;
                    writes.push(slot);
                } else if let Some(slot) = self.destination(target, state)? {
                    writes.push(slot);
                }
            } else {
                self.value(arg, state)?;
            }
        }
        // Later arguments are evaluated before the callee can write to out
        // parameters. This rejects F(out x, x) when x starts unassigned.
        for slot in writes {
            state[slot] = true;
        }
        Ok(())
    }

    fn value(&self, expr: &Expr, state: &mut State) -> Result<()> {
        match &expr.kind {
            E::Const(_) | E::Float(_) | E::Decimal(_) | E::Null | E::String(_) | E::Static(_) => {}
            E::Load(slot) | E::Address(slot) => self.read(*slot, state)?,
            E::Assign {
                target, op, value, ..
            } => {
                let dest = self.destination(target, state)?;
                if op.is_some()
                    && let Some(slot) = dest
                {
                    self.read(slot, state)?;
                }
                if op.as_deref() == Some("??") {
                    self.value(value, &mut state.clone())?;
                } else {
                    self.value(value, state)?;
                }
                if let Some(slot) = dest {
                    state[slot] = true;
                }
            }
            E::Binary(op, ..) if op == "&&" || op == "||" => {
                let (mut yes, no) = self.condition(expr, state.clone())?;
                join(&mut yes, no);
                if let Some(after) = yes {
                    *state = after;
                }
            }
            E::Choice(test, yes, no) => {
                let (mut a, mut b) = self.condition(test, state.clone())?;
                if let Some(then) = &mut a {
                    self.value(yes, then)?;
                }
                if no
                    .as_deref()
                    .is_some_and(|n| matches!(n.kind, E::Builtin(Builtin::UnreachableValue, _)))
                {
                    b = None;
                } else if let (Some(otherwise), Some(no)) = (&mut b, no) {
                    self.value(no, otherwise)?;
                }
                join(&mut a, b);
                if let Some(after) = a {
                    *state = after;
                }
            }
            E::Binary(op, left, right) if op == "??" => {
                self.value(left, state)?;
                self.value(right, &mut state.clone())?;
            }
            E::Sequence(left, right)
            | E::Binary(_, left, right)
            | E::Index(left, right)
            | E::Item {
                receiver: left,
                index: right,
                ..
            } => {
                self.value(left, state)?;
                self.value(right, state)?;
            }
            E::Deref(inner)
            | E::Borrow(inner)
            | E::Length(inner)
            | E::Unary(_, inner)
            | E::Widen(inner)
            | E::Field(inner, _)
            | E::ObjectField(inner, _)
            | E::AsInterface(inner)
            | E::IsInstance(inner, _) => self.value(inner, state)?,
            E::Cell(base, row, col) => {
                self.value(base, state)?;
                self.value(row, state)?;
                self.value(col, state)?;
            }
            E::Matrix(rows, cols, values) => {
                self.value(rows, state)?;
                self.value(cols, state)?;
                for value in values {
                    self.value(value, state)?;
                }
            }
            E::Array(length, elements) => {
                self.value(length, state)?;
                for element in elements {
                    self.value(element, state)?;
                }
            }
            E::Struct(_, fields) | E::NewObject { fields, .. } | E::RecordCopy(_, fields) => {
                match &expr.kind {
                    E::NewObject { args, .. } => self.arguments(args, state)?,
                    E::RecordCopy(base, _) | E::Struct(Some(base), _) => self.value(base, state)?,
                    _ => {}
                }
                for (_, field) in fields {
                    self.value(field, state)?;
                }
            }
            E::CollectionInit(base, calls) => {
                self.value(base, state)?;
                for (_, args) in calls {
                    self.arguments(args, state)?;
                }
            }
            E::InstanceCall(_, receiver, args) => {
                self.value(receiver, state)?;
                self.arguments(args, state)?;
            }
            E::Call(_, args) | E::Builtin(_, args) => self.arguments(args, state)?,
        }
        Ok(())
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct LinearSlot {
    may_be_live: bool,
    may_be_moved: bool,
    // Native handles and the views borrowed from them share origin IDs.
    // Joining conditional expressions must retain all possible owners.
    origins: BTreeSet<usize>,
    stale_view: bool,
}

type LinearState = Vec<LinearSlot>;
type LinearEdge = Option<LinearState>;

fn join_linear(into: &mut LinearEdge, edge: LinearEdge) {
    if let Some(other) = edge {
        match into {
            None => *into = Some(other),
            Some(state) => {
                merge_slots(state, other);
            }
        }
    }
}

fn merge_slots(state: &mut LinearState, other: LinearState) {
    for (slot, rhs) in state.iter_mut().zip(other) {
        slot.may_be_live |= rhs.may_be_live;
        slot.may_be_moved |= rhs.may_be_moved;
        slot.origins.extend(rhs.origins);
        slot.stale_view |= rhs.stale_view;
    }
}

#[derive(Default)]
struct LinearExits {
    next: LinearEdge,
    returns: LinearEdge,
    breaks: LinearEdge,
    continues: LinearEdge,
    // Empty class name denotes a dynamic exception type (including rethrow).
    throws: BTreeMap<String, LinearState>,
}

impl LinearExits {
    fn throw(&mut self, name: String, state: LinearState) {
        match self.throws.entry(name) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(state);
            }
            std::collections::btree_map::Entry::Occupied(mut e) => merge_slots(e.get_mut(), state),
        }
    }

    fn merge(&mut self, other: Self) {
        join_linear(&mut self.next, other.next);
        join_linear(&mut self.returns, other.returns);
        join_linear(&mut self.breaks, other.breaks);
        join_linear(&mut self.continues, other.continues);
        for (class, state) in other.throws {
            self.throw(class, state);
        }
    }
}

pub(super) fn is_must_dispose(ty: &Type, layouts: &super::aggregates::Layouts) -> bool {
    matches!(ty, Type::Struct(name) if layouts.get(name.as_str()).is_some_and(|s| s.must_dispose))
}

fn is_zero_default_expr(expr: &Expr) -> bool {
    match &expr.kind {
        E::Builtin(Builtin::DefaultValue, _) => true,
        E::Struct(None, fields) => fields.is_empty(),
        _ => false,
    }
}

pub(super) fn check_linear(
    function: &Function,
    def: &super::Definition,
    definitions: &[super::Definition],
    layouts: &super::aggregates::Layouts,
    using_slots: &HashSet<usize>,
) -> Result<()> {
    let method = &def.method;
    if method.external || method.dispatch == crate::ast::Dispatch::Abstract {
        return Ok(());
    }
    if !function
        .locals
        .iter()
        .any(|ty| ty.native_buffer() || is_must_dispose(ty, layouts))
        && !layouts.values().any(|s| s.must_dispose)
    {
        return Ok(());
    }
    let mut tracked = vec![false; function.locals.len()];
    let mut names = vec![String::new(); function.locals.len()];
    for (slot, name, _) in &function.local_names {
        if *slot < function.locals.len()
            && is_must_dispose(&function.locals[*slot], layouts)
            && name != "this"
            && (!name.starts_with('#') || using_slots.contains(slot))
        {
            tracked[*slot] = true;
            names[*slot] = if name.starts_with("#using") {
                "using resource".to_owned()
            } else {
                name.clone()
            };
        }
    }
    for &slot in using_slots {
        if slot < function.locals.len() && is_must_dispose(&function.locals[slot], layouts) {
            tracked[slot] = true;
            if names[slot].is_empty() {
                names[slot] = "using resource".to_owned();
            }
        }
    }
    let mut state = vec![LinearSlot::default(); function.locals.len()];
    for (slot, &is_tracked) in tracked.iter().enumerate().take(function.param_count) {
        if is_tracked {
            state[slot].may_be_live = true;
        }
        if function.locals[slot].native_buffer() || function.locals[slot].native_arena() {
            state[slot].origins.insert(slot);
        }
    }
    let mut checker = LinearFlow {
        tracked: &tracked,
        names: &names,
        locals: &function.locals,
        definitions,
        layouts,
        using_slots,
        handlers: Vec::new(),
        loc: method.loc.clone(),
    };
    let mut exits = checker.stmt(&function.body, state)?;
    join_linear(&mut exits.returns, exits.next);
    for (_, thrown) in exits.throws {
        join_linear(&mut exits.returns, Some(thrown));
    }
    if let Some(final_state) = exits.returns {
        for (slot, s) in final_state.iter().enumerate() {
            if tracked[slot] && s.may_be_live {
                bail!(
                    "{}: error CSXX2034: '[MustDispose]' variable '{}' of type '{}' must be disposed or moved before leaving '{}'",
                    method.loc,
                    names[slot],
                    function.locals[slot],
                    method.name
                );
            }
        }
    }
    Ok(())
}

struct LinearFlow<'a> {
    tracked: &'a [bool],
    names: &'a [String],
    locals: &'a [Type],
    definitions: &'a [super::Definition],
    layouts: &'a super::aggregates::Layouts<'a>,
    using_slots: &'a HashSet<usize>,
    handlers: Vec<LinearState>,
    loc: Loc,
}

impl LinearFlow<'_> {
    fn local(expr: &Expr) -> Option<usize> {
        match &expr.kind {
            E::Borrow(value) | E::Deref(value) => Self::local(value),
            E::Load(slot) | E::Address(slot) => Some(*slot),
            _ => None,
        }
    }

    // Track view copies, slices, native handle aliases and ref struct fields.
    // An ordinary scalar computation cannot extend the lifetime of a view.
    fn origins(&self, expr: &Expr, state: &LinearState, out: &mut BTreeSet<usize>) {
        let mut add = |arg: &Expr| self.origins(arg, state, out);
        match &expr.kind {
            E::Load(id) | E::Address(id) => out.extend(&state[*id].origins),
            E::Deref(v)
            | E::Borrow(v)
            | E::Field(v, _)
            | E::Widen(v)
            | E::Sequence(_, v)
            | E::Assign { value: v, .. } => add(v),
            E::Choice(_, yes, no) => {
                add(yes);
                if let Some(no) = no {
                    add(no);
                }
            }
            E::Struct(base, fields) => {
                if let Some(base) = base {
                    add(base);
                }
                for (_, field) in fields {
                    add(field);
                }
            }
            E::Call(_, args) | E::Builtin(_, args)
                if super::spans::is_ref_like_type(&expr.ty, self.layouts) =>
            {
                for arg in args {
                    add(arg);
                }
            }
            _ => {}
        }
    }

    fn invalidate_views(&self, owner: usize, state: &mut LinearState) {
        self.invalidate_origins(&state[owner].origins.clone(), state);
    }

    fn invalidate_origins(&self, origins: &BTreeSet<usize>, state: &mut LinearState) {
        if origins.is_empty() {
            return;
        }
        for (ty, slot) in self.locals.iter().zip(state) {
            if !slot.origins.is_disjoint(origins)
                && super::spans::is_ref_like_type(ty, self.layouts)
            {
                slot.stale_view = true;
            }
        }
    }

    fn transfer_argument(&self, id: usize, args: &[Expr], state: &mut LinearState) {
        if let Some(def) = self.definitions.get(id)
            && crate::stdlib::is_queue(&def.class)
            && matches!(
                def.method.name.as_str(),
                "WriteAsync" | "TryWrite" | "Enqueue" | "Add" | "TryAdd"
            )
            && let Some(item) = args.first()
            && item.ty.native_buffer()
        {
            let mut origins = BTreeSet::new();
            self.origins(item, state, &mut origins);
            self.invalidate_origins(&origins, state);
        }
    }

    // A call can fail between two writes, even if the normal path later
    // reassigns the local or returns. Only track invalidations of outer
    // resources. Locals declared inside the try do not escape into a catch.
    fn potential_fault(&mut self, state: &LinearState) {
        for input in &mut self.handlers {
            for (outer, current) in input.iter_mut().zip(state) {
                if outer.may_be_live {
                    outer.may_be_moved |= current.may_be_moved;
                }
                if !outer.origins.is_empty() {
                    outer.stale_view |= current.stale_view;
                }
            }
        }
    }

    fn consume(&self, slot: usize, state: &mut LinearState) {
        self.invalidate_views(slot, state);
        state[slot] = LinearSlot {
            may_be_moved: true,
            ..LinearSlot::default()
        };
    }

    fn require_usable(&self, slot: usize, state: &LinearState) -> Result<()> {
        if state[slot].stale_view {
            bail!(
                "{}: error CSXX2028: native-backed view cannot be used after the owner was moved, reset or disposed",
                self.loc
            );
        }
        if self.tracked[slot] && state[slot].may_be_moved {
            bail!(
                "{}: error CSXX2035: use of moved or disposed '[MustDispose]' variable '{}'",
                self.loc,
                self.names[slot]
            );
        }
        Ok(())
    }

    fn stmt(&mut self, stmt: &S, mut state: LinearState) -> Result<LinearExits> {
        let mut result = LinearExits::default();
        match stmt {
            S::Located(line, child) => {
                let old = (self.loc.line, self.loc.column);
                self.loc.line = *line;
                self.loc.column = 1;
                result = self.stmt(child, state)?;
                (self.loc.line, self.loc.column) = old;
            }
            S::Block(body) => {
                result.next = Some(state);
                for child in body {
                    let Some(next) = result.next.take() else {
                        break;
                    };
                    result.merge(self.stmt(child, next)?);
                }
            }
            S::Expr(value) => {
                let produces_unassigned_must_dispose = is_must_dispose(&value.ty, self.layouts)
                    && !matches!(value.kind, E::Assign { .. })
                    && !is_zero_default_expr(value);
                self.value(value, &mut state, false)?;
                if produces_unassigned_must_dispose {
                    bail!(
                        "{}: error CSXX2034: unused '[MustDispose]' value of type '{}' must be disposed or assigned",
                        self.loc,
                        value.ty
                    );
                }
                result.next = Some(state);
            }
            S::Return(value) => {
                if let Some(value) = value {
                    self.value(value, &mut state, false)?;
                }
                result.returns = Some(state);
            }
            S::Throw(value) => {
                self.value(value, &mut state, false)?;
                let mut thrown = value;
                while let E::AsInterface(inner) | E::Widen(inner) = &thrown.kind {
                    thrown = inner;
                }
                let class = match (&thrown.ty, &thrown.kind) {
                    (Type::Class(name), E::NewObject { .. }) => name.clone(),
                    _ => String::new(),
                };
                result.throw(class, state);
            }
            S::Break => result.breaks = Some(state),
            S::Continue => result.continues = Some(state),
            S::Unreachable => {}
            S::TypeSwitch { receiver, cases } => {
                self.value(receiver, &mut state, false)?;
                for (_, body) in cases {
                    result.merge(self.stmt(body, state.clone())?);
                }
            }
            S::If(cond, yes, no) => {
                self.value(cond, &mut state, false)?;
                let yes_state = state.clone();
                let no_state = state;
                if !matches!(cond.kind, E::Const(0)) {
                    result = self.stmt(yes, yes_state)?;
                }
                if !matches!(cond.kind, E::Const(n) if n != 0) {
                    if let Some(no) = no {
                        result.merge(self.stmt(no, no_state)?);
                    } else {
                        join_linear(&mut result.next, Some(no_state));
                    }
                }
            }
            S::Do(cond, body) => {
                let mut entry = state;
                loop {
                    let before = entry.clone();
                    let exits = self.stmt(body, entry.clone())?;
                    let mut test = exits.next;
                    join_linear(&mut test, exits.continues);
                    let mut next = exits.breaks;
                    if let Some(mut input) = test {
                        self.value(cond, &mut input, false)?;
                        if !matches!(cond.kind, E::Const(0)) {
                            merge_slots(&mut entry, input.clone());
                        }
                        if !matches!(cond.kind, E::Const(n) if n != 0) {
                            join_linear(&mut next, Some(input));
                        }
                    }
                    result.next = next;
                    join_linear(&mut result.returns, exits.returns);
                    for (class, state) in exits.throws {
                        result.throw(class, state);
                    }
                    if before == entry {
                        break;
                    }
                }
            }
            S::While(cond, body) => {
                result = self.loop_body(state, Some(cond), None, body)?;
            }
            S::For(init, cond, update, body) => {
                if let Some(init) = init {
                    result = self.stmt(init, state)?;
                } else {
                    result.next = Some(state);
                }
                if let Some(input) = result.next.take() {
                    result.merge(self.loop_body(input, cond.as_ref(), update.as_ref(), body)?);
                }
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                // A runtime fault can enter finally before a later assignment
                // repairs an invalidated borrow. Keep this handler active
                // through catch bodies as those can also raise a new fault.
                if finally.is_some() {
                    self.handlers.push(state.clone());
                }
                if !catches.is_empty() {
                    self.handlers.push(state.clone());
                }
                result = self.stmt(body, state.clone())?;
                let mut implicit = if catches.is_empty() {
                    None
                } else {
                    self.handlers.pop()
                };
                join_linear(&mut implicit, result.next.clone());
                let mut thrown = std::mem::take(&mut result.throws);
                for catch in catches {
                    let mut input = implicit.clone();
                    thrown.retain(|class, edge| {
                        let exact = catch.classes.is_empty() || catch.classes.contains(class);
                        if exact || class.is_empty() {
                            join_linear(&mut input, Some(edge.clone()));
                        }
                        !exact
                    });
                    result.merge(self.stmt(&catch.body, input.unwrap())?);
                }
                for (class, edge) in thrown {
                    result.throw(class, edge);
                }
                if let Some(block) = finally {
                    let interrupted = self.handlers.pop().unwrap();
                    if interrupted != state {
                        // Check uses in the cleanup. Only normal and explicit
                        // throw exits carry disposal obligations out of it.
                        self.stmt(block, interrupted)?;
                    }
                    let pending = std::mem::take(&mut result.throws);
                    let mut cleanup_faults = LinearExits::default();
                    let mut apply = |edge: LinearEdge| -> Result<LinearEdge> {
                        let Some(s) = edge else {
                            return Ok(None);
                        };
                        let mut cleanup = self.stmt(block, s)?;
                        let normal = cleanup.next.take();
                        cleanup_faults.merge(cleanup);
                        Ok(normal)
                    };
                    if result.next.is_none()
                        && result.returns.is_none()
                        && result.breaks.is_none()
                        && result.continues.is_none()
                        && pending.is_empty()
                    {
                        apply(Some(state))?;
                    }
                    result.next = apply(result.next)?;
                    result.returns = apply(result.returns)?;
                    result.breaks = apply(result.breaks)?;
                    result.continues = apply(result.continues)?;
                    for (class, edge) in pending {
                        if let Some(cleaned) = apply(Some(edge))? {
                            result.throw(class, cleaned);
                        }
                    }
                    result.merge(cleanup_faults);
                }
            }
        }
        Ok(result)
    }

    fn loop_body(
        &mut self,
        mut entry: LinearState,
        cond: Option<&Expr>,
        update: Option<&Expr>,
        body: &S,
    ) -> Result<LinearExits> {
        let mut result = LinearExits::default();
        loop {
            let before = entry.clone();
            let mut after_cond = entry.clone();
            if let Some(cond) = cond {
                self.value(cond, &mut after_cond, false)?;
            }
            let mut next = if matches!(cond, Some(Expr { kind: E::Const(n), .. }) if *n != 0)
                || cond.is_none()
            {
                None
            } else {
                Some(after_cond.clone())
            };
            if !matches!(
                cond,
                Some(Expr {
                    kind: E::Const(0),
                    ..
                })
            ) {
                let mut inner = self.stmt(body, after_cond)?;
                join_linear(&mut next, inner.breaks);
                join_linear(&mut result.returns, inner.returns);
                for (class, state) in inner.throws {
                    result.throw(class, state);
                }
                join_linear(&mut inner.next, inner.continues);
                if let Some(mut back_state) = inner.next {
                    if let Some(update) = update {
                        self.value(update, &mut back_state, false)?;
                    }
                    let mut merged_entry = Some(entry);
                    join_linear(&mut merged_entry, Some(back_state));
                    entry = merged_entry.unwrap();
                }
            }
            result.next = next;
            if before == entry {
                break;
            }
        }
        Ok(result)
    }

    fn value(
        &mut self,
        expr: &Expr,
        state: &mut LinearState,
        non_consuming_read: bool,
    ) -> Result<()> {
        let fallible = !self.handlers.is_empty()
            && matches!(
                expr.kind,
                E::Call(..)
                    | E::Builtin(..)
                    | E::InstanceCall(..)
                    | E::Index(..)
                    | E::Cell(..)
                    | E::Item { .. }
                    | E::Binary(..)
                    | E::NewObject { .. }
                    | E::Array(..)
                    | E::Matrix(..)
                    | E::ObjectField(..)
                    | E::Length(..)
            );
        if fallible {
            self.potential_fault(state);
        }
        match &expr.kind {
            E::Const(_) | E::Float(_) | E::Decimal(_) | E::Null | E::String(_) | E::Static(_) => {}
            E::Load(slot) => {
                self.require_usable(*slot, state)?;
                if self.tracked[*slot] && !non_consuming_read {
                    if self.using_slots.contains(slot) {
                        bail!(
                            "{}: error CSXX2035: cannot move 'using' variable '{}' by value because it is disposed at scope exit; call '.Move()' or remove 'using'",
                            self.loc,
                            self.names[*slot]
                        );
                    }
                    if state[*slot].may_be_live {
                        self.consume(*slot, state);
                    }
                }
            }
            E::Address(slot) => self.require_usable(*slot, state)?,
            E::Field(inner, _) => {
                if let E::Load(slot) = inner.kind
                    && self.tracked.get(slot).copied().unwrap_or(false)
                {
                    self.require_usable(slot, state)?;
                } else {
                    self.value(inner, state, true)?;
                }
            }
            E::Borrow(inner) => match &inner.kind {
                E::Load(slot) if self.tracked.get(*slot).copied().unwrap_or(false) => {
                    if matches!(expr.ty, Type::ByRef(_, true)) {
                        if state[*slot].may_be_live {
                            bail!(
                                "{}: error CSXX2034: cannot overwrite live '[MustDispose]' variable '{}' via out parameter without disposing it first",
                                self.loc,
                                self.names[*slot]
                            );
                        }
                        state[*slot] = LinearSlot {
                            may_be_live: true,
                            ..LinearSlot::default()
                        };
                        if self.locals[*slot].native_arena() {
                            state[*slot].origins.insert(*slot);
                        }
                    } else {
                        self.require_usable(*slot, state)?;
                    }
                }
                _ => self.value(inner, state, true)?,
            },
            E::Assign {
                target, op, value, ..
            } => {
                if op.is_none()
                    && let E::Load(slot) = target.kind
                    && (self.locals[slot].native_buffer()
                        || super::spans::is_ref_like_type(&self.locals[slot], self.layouts))
                {
                    let mut origins = BTreeSet::new();
                    self.origins(value, state, &mut origins);
                    self.value(value, state, false)?;
                    if self.locals[slot].native_buffer() && origins.is_empty() {
                        origins.insert(slot);
                    }
                    state[slot] = LinearSlot {
                        origins,
                        ..LinearSlot::default()
                    };
                    return Ok(());
                }
                if op.is_none()
                    && let E::Load(slot) = target.kind
                    && self.tracked.get(slot).copied().unwrap_or(false)
                {
                    self.value(value, state, false)?;
                    if state[slot].may_be_live {
                        bail!(
                            "{}: error CSXX2034: cannot overwrite live '[MustDispose]' variable '{}' without disposing it first",
                            self.loc,
                            self.names[slot]
                        );
                    }
                    state[slot] = if is_zero_default_expr(value) {
                        LinearSlot::default()
                    } else {
                        LinearSlot {
                            may_be_live: true,
                            ..LinearSlot::default()
                        }
                    };
                    if self.locals[slot].native_arena() {
                        state[slot].origins.insert(slot);
                    }
                    return Ok(());
                }
                self.value(target, state, true)?;
                self.value(value, state, false)?;
            }
            E::Call(fn_id, args) => {
                let callee = self.definitions.get(*fn_id).map(|d| &d.method);
                if let Some(m) = callee
                    && m.instance
                    && let Some(first) = args.first()
                    && let Some(slot) = Self::local(first)
                    && m.params.is_empty()
                {
                    let native =
                        self.locals[slot].native_buffer() || self.locals[slot].native_arena();
                    if native && matches!(m.name.as_str(), "Move" | "Reset" | "Dispose") {
                        self.invalidate_views(slot, state);
                    }
                    if self.tracked[slot] && m.name == "Dispose" {
                        // Binding already rejected explicit Dispose on a using
                        // variable, even inside a user-written finally.
                        let automatic = self.using_slots.contains(&slot);
                        if !automatic && (state[slot].may_be_moved || !state[slot].may_be_live) {
                            bail!(
                                "{}: error CSXX2035: cannot dispose '[MustDispose]' variable '{}' after it was already moved or disposed",
                                self.loc,
                                self.names[slot]
                            );
                        }
                        self.consume(slot, state);
                        return Ok(());
                    }
                    if self.tracked[slot] && m.name == "Move" && m.ret == self.locals[slot] {
                        if state[slot].may_be_moved || !state[slot].may_be_live {
                            bail!(
                                "{}: error CSXX2035: cannot move '[MustDispose]' variable '{}' after it was already moved or disposed",
                                self.loc,
                                self.names[slot]
                            );
                        }
                        self.consume(slot, state);
                        return Ok(());
                    }
                }
                for arg in args {
                    self.value(arg, state, false)?;
                }
            }
            E::Builtin(Builtin::Equal | Builtin::Hash | Builtin::SizeOf, args) => {
                for arg in args {
                    self.value(arg, state, true)?;
                }
            }
            E::Builtin(Builtin::Spawn { .. }, args) => {
                let mut sent = BTreeSet::new();
                for arg in args {
                    if arg.ty.native_buffer() {
                        self.origins(arg, state, &mut sent);
                    }
                    self.value(arg, state, false)?;
                }
                // The launch packet takes a new generation after argument
                // evaluation, before a worker may see the value.
                self.invalidate_origins(&sent, state);
            }
            E::Builtin(_, args) => {
                for arg in args {
                    self.value(arg, state, false)?;
                }
            }
            E::Choice(test, yes, no) => {
                self.value(test, state, false)?;
                let mut a = state.clone();
                self.value(yes, &mut a, non_consuming_read)?;
                let mut merged = Some(a);
                if let Some(no) = no
                    && !matches!(no.kind, E::Builtin(Builtin::UnreachableValue, _))
                {
                    let mut b = state.clone();
                    self.value(no, &mut b, non_consuming_read)?;
                    join_linear(&mut merged, Some(b));
                } else if no.is_none() {
                    join_linear(&mut merged, Some(state.clone()));
                }
                *state = merged.unwrap();
            }
            E::Binary(op, left, right) if op == "&&" || op == "||" || op == "??" => {
                self.value(left, state, false)?;
                let mut rhs_state = state.clone();
                self.value(right, &mut rhs_state, false)?;
                let mut merged = Some(state.clone());
                join_linear(&mut merged, Some(rhs_state));
                *state = merged.unwrap();
            }
            E::Sequence(left, right) => {
                let non_consuming_left =
                    matches!(right.kind, E::String(_)) && matches!(left.kind, E::Load(_));
                self.value(left, state, non_consuming_left)?;
                self.value(right, state, non_consuming_read)?;
            }
            E::Binary(_, left, right)
            | E::Index(left, right)
            | E::Item {
                receiver: left,
                index: right,
                ..
            } => {
                self.value(left, state, false)?;
                self.value(right, state, false)?;
            }
            E::Deref(inner)
            | E::Length(inner)
            | E::Unary(_, inner)
            | E::Widen(inner)
            | E::ObjectField(inner, _)
            | E::AsInterface(inner)
            | E::IsInstance(inner, _) => self.value(inner, state, non_consuming_read)?,
            E::Cell(base, row, col) => {
                self.value(base, state, false)?;
                self.value(row, state, false)?;
                self.value(col, state, false)?;
            }
            E::Matrix(rows, cols, values) => {
                self.value(rows, state, false)?;
                self.value(cols, state, false)?;
                for v in values {
                    self.value(v, state, false)?;
                }
            }
            E::Array(length, elements) => {
                self.value(length, state, false)?;
                for e in elements {
                    self.value(e, state, false)?;
                }
            }
            E::Struct(base, fields) => {
                if let Some(base) = base {
                    self.value(base, state, false)?;
                }
                for (_, f) in fields {
                    self.value(f, state, false)?;
                }
            }
            E::NewObject { args, fields, .. } => {
                for a in args {
                    self.value(a, state, false)?;
                }
                for (_, f) in fields {
                    self.value(f, state, false)?;
                }
            }
            E::RecordCopy(base, fields) => {
                self.value(base, state, false)?;
                for (_, f) in fields {
                    self.value(f, state, false)?;
                }
            }
            E::CollectionInit(base, calls) => {
                self.value(base, state, false)?;
                for (id, args) in calls {
                    for a in args {
                        self.value(a, state, false)?;
                    }
                    self.transfer_argument(*id, args, state);
                    self.potential_fault(state);
                }
            }
            E::InstanceCall(id, receiver, args) => {
                self.value(receiver, state, false)?;
                for a in args {
                    self.value(a, state, false)?;
                }
                self.transfer_argument(*id, args, state);
            }
        }
        // The callee can throw after evaluating a consuming argument.
        // Move and Dispose themselves return early above.
        if fallible {
            self.potential_fault(state);
        }
        Ok(())
    }
}
